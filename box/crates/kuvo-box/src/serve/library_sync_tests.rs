//! Two resident peer connections and real Library loops on the loopback relay.
#[path = "../../tests/support/peer_relay.rs"]
mod peer_relay;

use super::*;
use kuvo_peers::setup_lists::ResidentPeers;
use kuvo_services::library::LibraryStore;
use peer_relay::{projection, public, stand_in};

fn start_library(
    home: &Path,
    peers: &ResidentPeers,
    name: &'static str,
    tasks: &mut tokio::task::JoinSet<()>,
) -> watch::Receiver<u64> {
    let root = home.join("library");
    fs::create_dir_all(&root).unwrap();
    let path = home.join(name).to_str().unwrap().to_owned();
    let row = json!({
        "formatVersion":1, "id":LibraryStore::id_of(&path), "path":path, "name":name,
        "kind":"document", "type":"application/pdf", "how":"attached",
        "session":"ses_fixture", "at":"2026-11-20T10:00:00.000Z"
    });
    fs::write(root.join("log.jsonl"), format!("{row}\n")).unwrap();
    let service = LibraryService::open(
        root,
        LibraryOptions {
            bots: home.join("bots"),
            sessions: home.join("agents/sessions"),
            artifacts: None,
            computer: Arc::new(|| "Computer".into()),
            platform: ThumbnailPlatform::current(),
            clock: None,
        },
    )
    .unwrap();
    let (notify, changes) = watch::channel(0);
    tasks.spawn(sync_peer_snapshots(
        home.join("run"),
        peers.reader(),
        peers.relay_handle().unwrap(),
        ArtifactHandle::Unavailable,
        LibraryHandle::Ready(service),
        notify,
        Arc::default(),
    ));
    changes
}

async fn received(home: &Path, peer: u8, mut changes: watch::Receiver<u64>) -> String {
    let path = home
        .join("run/peers")
        .join(encode(&public(peer)))
        .join(LIBRARY_FILE);
    while !path.exists() {
        changes.changed().await.unwrap();
    }
    let copy: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let items = copy["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    items[0]["name"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_library_request_before_the_other_library_starts_gets_its_first_copy() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (url, _relay) = stand_in().await;
    let first = projection(a.path(), &url, 1, &[2]).await;
    let late = projection(b.path(), &url, 2, &[1]).await;
    let mut events = late.relay_handle().unwrap().subscribe().unwrap();
    let mut tasks = tokio::task::JoinSet::new();
    let changes_a = start_library(a.path(), &first, "first.pdf", &mut tasks);

    // Wait for delivery on B's connection before subscribing its Library.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RelayEvent::Mail { envelope, .. } = &*events.recv().await.unwrap()
                && envelope.0.get("ask").and_then(Value::as_str) == Some("library-copy")
            {
                assert!(!envelope.0.contains_key("libraryDigest"));
                break;
            }
        }
    })
    .await
    .expect("the first request arrived before B's Library started");
    let changes_b = start_library(b.path(), &late, "late.pdf", &mut tasks);
    let wait = Duration::from_secs(10);
    let on_b = tokio::time::timeout(wait, received(b.path(), 1, changes_b))
        .await
        .expect("the late request gets the first Library");
    assert_eq!(on_b, "first.pdf");
    let on_a = tokio::time::timeout(wait, received(a.path(), 2, changes_a))
        .await
        .expect("the early requester also receives the other Library");
    assert_eq!(on_a, "late.pdf");
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(
            &*event,
            RelayEvent::Disconnected(_) | RelayEvent::Connected(_)
        ));
    }
}
