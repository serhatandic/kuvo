//! Two setup owners and the member's real socket. Count the relay frames
//! belonging to the edit, separately from presence and other setup traffic.
#[path = "../../../kuvo_peers/tests/support/relay.rs"]
mod wire;

use super::*;
use crate::actor::{Command, relay_config, replication::marketplace_replication_tests::pair};
use kuvo_peers::{reach::Reach, relay::RelayEvent, setup_lists::ResidentPeers};
use kuvo_wire::{frames, keys::decode_exact, mail::Envelope};
use std::sync::Arc;
use wire::TestRelay;

struct Pair {
    main: Owner,
    member: Owner,
    wire: TestRelay,
    peers: ResidentPeers,
    _root: tempfile::TempDir,
}

impl Pair {
    async fn new(away: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let (main, member) = pair(root.path()).await;
        let home = root.path().join("member");
        let run = home.join("run");
        if away {
            let key = &member.link.setup().unwrap().position.primary;
            Reach::load(&run).unreachable(&run, key, 1_000_000).unwrap();
        }
        let (relay, wire, _) = TestRelay::welcome(|config| {
            *config = relay_config(
                &member.link,
                member.identity.as_ref().unwrap(),
                &config.url,
                member.kind,
            )
            .unwrap();
        })
        .await;
        let start = Instant::now();
        let peers = ResidentPeers::start(
            &home,
            member.peer_roster().unwrap(),
            Some(relay),
            None,
            Arc::new(move || 1_000_000 + start.elapsed().as_millis() as i64),
        )
        .await
        .unwrap();
        let mut reader = peers.reader();
        while !reader.view().relay_connected {
            reader.changed().await.unwrap();
        }
        let (mut main, _) = main.owner(None).unwrap();
        main.lease.hold(&main.link);
        let (mut member, _) = member.owner(peers.relay_handle()).unwrap();
        assert!(member.handle.heard.set(reader).is_ok());
        member.next_edits = None;
        Self {
            main,
            member,
            wire,
            peers,
            _root: root,
        }
    }

    async fn submit(&mut self, operation: &str) -> String {
        let target = edits::Target {
            kind: crate::SharedKind::SetupUsageNotices,
        };
        let before = edits::view(&self.member.files, &self.member.link, target, false).unwrap();
        let edit = edits::Edit::read(json!({
            "ref":target, "operation":operation, "baseRevision":before["revision"],
            "fields":{"underTenPercent":"never"},
        }))
        .unwrap();
        let pending = self
            .member
            .execute(Command::SubmitEdit(edit, edits::Submitter::Computer))
            .await
            .unwrap();
        assert_eq!(pending.status, 202);
        pending.value["operation"].as_str().unwrap().to_owned()
    }

    async fn edits_sent(&mut self) -> Vec<(usize, Value)> {
        // The pong follows all writes completed by the relay sender.
        self.wire.heard().await;
        let main = self.main.own().unwrap();
        let member = decode_exact(&self.member.own().unwrap().public).unwrap();
        self.wire
            .1
            .drain(..)
            .filter_map(|packet| {
                let (frames::Kind::Mail, _, body) = frames::read_frame(packet.get(17..)?)? else {
                    return None;
                };
                let mut mail = Envelope::open(body, &main.key, &member).unwrap();
                mail.0
                    .remove("scopedOfflineEdit")
                    .map(|edit| (packet.len(), edit))
            })
            .collect()
    }

    async fn announce_main(&mut self) {
        let main = self.main.own().unwrap();
        let host = self.member.host(&main.public).unwrap();
        let key = decode_exact(&self.member.own().unwrap().public).unwrap();
        let now = self.peers.reader().now();
        let mail =
            json!({"at":now,"agents":{"at":now,"list":[],"computer":{"kuvo":"0.8.0-beta.105"}}});
        let bytes = Envelope(mail.as_object().unwrap().clone())
            .seal(&main.key, &key)
            .unwrap();
        self.wire
            .send(frames::relay_send(&host.address, &bytes))
            .await;
        let mut reader = self.peers.reader();
        while reader
            .view()
            .confirmed_announcement(&main.public)
            .and_then(|entry| entry.heard)
            < Some(now)
        {
            reader.changed().await.unwrap();
        }
    }

    async fn hear_main(&mut self) {
        self.announce_main().await;
        let main = self.main.own().unwrap();
        let host = self.member.host(&main.public).unwrap();
        let event = self
            .member
            .network
            .as_mut()
            .unwrap()
            .events
            .recv()
            .await
            .unwrap();
        assert!(matches!(event.as_ref(), RelayEvent::Mail { key, .. } if *key == host.key));
        self.member.receive(&event).await.unwrap();
    }
}

#[tokio::test]
async fn one_pending_edit_sends_nothing_in_an_hour_away() {
    let mut pair = Pair::new(true).await;
    pair.submit("usage-quiet").await;
    // [0, 3600): the initial submission, then every deadline in the hour.
    for tick in 1..=720 {
        if tick % 6 == 0 {
            pair.wire.heard().await;
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::time::resume();
        let due = pair
            .member
            .next_edits
            .expect("the saved edit still needs an attempt");
        if tick < 720 && due <= Instant::now() {
            pair.member.next_edits = None;
            pair.member.flush_edits().await.unwrap();
        }
    }
    let sent = pair.edits_sent().await;
    let bytes = sent.iter().map(|(size, _)| size).sum::<usize>();
    eprintln!(
        "one edit, one hour away: {} mails, {bytes} bytes",
        sent.len()
    );
    assert_eq!((sent.len(), bytes), (0, 0));
    assert_eq!(edits::waiting(&pair.member.files).unwrap().len(), 1);
}

#[tokio::test]
async fn the_returning_main_gets_the_saved_edit_before_the_timer() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut pair = Pair::new(true).await;
        let operation = pair.submit("usage-quiet").await;
        let original = pair.member.next_edits.unwrap();
        assert!(pair.edits_sent().await.is_empty());
        pair.hear_main().await;
        let due = pair.member.next_edits.take().unwrap();
        assert!(
            due < original && due <= Instant::now(),
            "still waiting for a timer"
        );
        pair.member.flush_edits().await.unwrap();
        let sent = pair.edits_sent().await;
        assert_eq!(sent.len(), 1);
        let envelope =
            edits::Envelope::read(&sent[0].1, &pair.member.own().unwrap().public).unwrap();
        let receipt = pair.main.settle_edit(&envelope).await.unwrap().unwrap();
        assert_eq!(receipt["operation"], operation);
        assert_eq!(receipt["status"], "committed");
        assert_eq!(
            pair.main
                .link
                .value(crate::SharedKind::SetupUsageNotices)
                .unwrap()["underTenPercent"],
            "never"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unanswered_edits_back_off_once_per_round_and_a_new_edit_resets_them() {
    let mut pair = Pair::new(false).await;
    let mut began = Instant::now();
    pair.submit("first").await;
    pair.submit("second").await;
    for seconds in [5, 10, 20, 40, 80, 160, 300, 300] {
        let due = pair.member.next_edits.take().unwrap();
        let delay = Duration::from_secs(seconds);
        assert!(
            due >= began + delay && due <= Instant::now() + delay,
            "expected {seconds}s"
        );
        pair.wire.pass_alive(delay).await;
        began = Instant::now();
        pair.member.flush_edits().await.unwrap();
    }
    pair.submit("third").await;
    assert!(pair.member.next_edits.unwrap() <= Instant::now() + Duration::from_secs(5));
}

#[tokio::test]
async fn reconnecting_wakes_an_unknown_main_but_does_not_mail_an_absent_one() {
    for away in [true, false] {
        let mut pair = Pair::new(away).await;
        pair.submit("waiting").await;
        let expected = usize::from(!away);
        assert_eq!(pair.edits_sent().await.len(), expected);
        pair.wire.pass_alive(Duration::from_secs(5)).await;
        pair.member.next_edits = None;
        pair.member.flush_edits().await.unwrap();
        assert_eq!(pair.edits_sent().await.len(), expected);
        let due = pair.member.next_edits.unwrap();
        pair.member
            .receive(&RelayEvent::Connected([0; 16]))
            .await
            .unwrap();
        let now = pair.member.next_edits.take().unwrap();
        assert!(now < due && now <= Instant::now());
        pair.member.flush_edits().await.unwrap();
        assert_eq!(pair.edits_sent().await.len(), expected);
        assert!(pair.member.next_edits.unwrap() <= Instant::now() + Duration::from_secs(5));
    }
}

#[tokio::test]
async fn an_old_announcement_no_longer_counts_as_a_present_main() {
    let mut pair = Pair::new(false).await;
    pair.hear_main().await;
    pair.member.lease.hold(&pair.member.link);
    assert!(pair.member.can_report_to_main());
    pair.wire.pass_alive(Duration::from_secs(31 * 60)).await;
    pair.member.lease.hold(&pair.member.link);
    assert!(!pair.member.can_report_to_main());
    pair.submit("after-silence").await;
    assert!(pair.edits_sent().await.is_empty());
    let later = pair.member.next_edits.unwrap();

    // Let the peer watcher see the return without consuming the matching
    // relay event in the setup owner. Both paths must wake it independently.
    tokio::time::timeout(Duration::from_secs(10), async {
        let _handle = pair.member.handle.clone().with_peers(pair.peers.reader());
        let initial = pair.member.rx.recv().await.unwrap();
        pair.member.request(initial).await;
        assert_eq!(pair.member.next_edits, Some(later));
        pair.announce_main().await;
        let change = pair.member.rx.recv().await.unwrap();
        pair.member.request(change).await;
        let due = pair.member.next_edits.take().unwrap();
        assert!(due < later && due <= Instant::now());
        pair.member.flush_edits().await.unwrap();
        assert_eq!(pair.edits_sent().await.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn startup_checks_the_saved_absence_before_the_first_remote_attempt() {
    let mut pair = Pair::new(true).await;
    pair.submit("before-restart").await;
    assert!(pair.edits_sent().await.is_empty());

    let home = pair._root.path().join("member");
    let prepared = crate::SetupRuntime::prepare(&home, "Desk".into(), false, None)
        .await
        .unwrap();
    let (mut restarted, _) = prepared.owner(pair.peers.relay_handle()).unwrap();
    restarted.directory_expected = true;
    restarted.next_edits = None;
    restarted.flush_edits().await.unwrap();
    assert!(restarted.next_edits.is_some());
    assert!(
        pair.edits_sent().await.is_empty(),
        "sent before reading reach"
    );

    pair.hear_main().await;
    let _handle = restarted.handle.clone().with_peers(pair.peers.reader());
    let initial = tokio::time::timeout(Duration::from_secs(10), restarted.rx.recv())
        .await
        .unwrap()
        .unwrap();
    restarted.request(initial).await;
    assert!(restarted.next_edits.take().unwrap() <= Instant::now());
    restarted.flush_edits().await.unwrap();
    assert_eq!(pair.edits_sent().await.len(), 1);
}

#[tokio::test]
async fn a_late_receipt_cannot_clear_a_saved_edit_after_the_main_changes() {
    let mut pair = Pair::new(true).await;
    let operation = pair.submit("during-handover").await;
    // The row still names the former main until the first attempt to
    // deliver it to the successor. The operation stays the same.
    let mut row = edits::read_outgoing(&pair.member.files, &operation)
        .unwrap()
        .unwrap();
    let former = kuvo_wire::keys::encode(&wire::public(wire::PEER_KEY));
    row.owner = former.clone();
    row.keep(&pair.member.files).unwrap();
    pair.member.next_edits = None;
    pair.member.flush_edits().await.unwrap();
    let late = edits::interrupted(&operation, "The main computer changed.");
    pair.member
        .receive_edit_receipt(&former, &json!({"setup": row.setup, "receipt": late}))
        .unwrap();
    assert_eq!(edits::waiting(&pair.member.files).unwrap().len(), 1);
    assert!(pair.edits_sent().await.is_empty());
    pair.hear_main().await;
    pair.member.flush_edits().await.unwrap();
    let sent = pair.edits_sent().await;
    assert_eq!(sent.len(), 1);
    let envelope = edits::Envelope::read(&sent[0].1, &pair.member.own().unwrap().public).unwrap();
    let receipt = pair.main.settle_edit(&envelope).await.unwrap().unwrap();
    assert_eq!(receipt["status"], "committed");
    pair.member
        .receive_edit_receipt(
            &pair.main.own().unwrap().public,
            &json!({"setup": row.setup, "receipt": receipt}),
        )
        .unwrap();
    assert!(edits::waiting(&pair.member.files).unwrap().is_empty());
}

// The resident starts the setup before attaching its peer directory. A
// main can renew then and change which apps it accepts. No second lease,
// inventory report or timer should be needed to publish that change.
#[tokio::test]
async fn a_publication_held_at_startup_resumes_once_when_the_directory_arrives() {
    use kuvo_wire::documents::{self, Kind};
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (relay, mut wire, _) = TestRelay::welcome(|config| {
        *config = relay_config(
            &main.link,
            main.identity.as_ref().unwrap(),
            &config.url,
            main.kind,
        )
        .unwrap();
    })
    .await;
    let peers = ResidentPeers::start(
        &root.path().join("main"),
        main.peer_roster().unwrap(),
        Some(relay),
        None,
        Arc::new(|| 1_000_000),
    )
    .await
    .unwrap();
    let mut reader = peers.reader();
    while !reader.view().relay_connected {
        reader.changed().await.unwrap();
    }
    let (mut main, _) = main.owner(peers.relay_handle()).unwrap();
    main.directory_expected = true;
    main.lease.hold(&main.link);
    let member = member.identity.as_ref().unwrap();
    let sender = decode_exact(&main.own().unwrap().public).unwrap();
    let shared = |packet: &Vec<u8>| {
        let (frames::Kind::Mail, _, body) = frames::read_frame(packet.get(17..)?)? else {
            return None;
        };
        let mail = Envelope::open(body, &member.key, &sender).ok()?;
        let doc = mail.0.get("docs")?["give"].get(0)?.clone();
        let doc = documents::verify(serde_json::from_value(doc).unwrap()).unwrap();
        (doc.kind == Kind::SetupShared).then_some(packet.len())
    };
    main.publish(false).await.unwrap();
    wire.heard().await;
    assert_eq!(wire.1.iter().filter_map(shared).count(), 0);

    let _handle = main.handle.clone().with_peers(reader);
    let initial = tokio::time::timeout(Duration::from_secs(10), main.rx.recv())
        .await
        .unwrap()
        .unwrap();
    main.request(initial).await;
    wire.heard().await;
    let bytes = wire.1.iter().filter_map(shared).collect::<Vec<_>>();
    assert_eq!(bytes.len(), 1, "the member still lacks the signed setup");
    assert!(bytes[0] < 8192);
    main.peers_changed().await.unwrap();
    wire.heard().await;
    assert_eq!(wire.1.iter().filter_map(shared).count(), 1);
}
