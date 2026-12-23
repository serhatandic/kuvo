//! What other programs change in the queue's files while a real queue is at work.

use super::*;
use crate::queue::{copies::files as copies, memory};
use kuvo_peers::{
    devices::Devices, session::ComputerKind, setup_lists::{ResidentPeers, system_clock},
};

/// A queue as a computer without others has it, loaded, and what it needs for as long as it's used.
pub(super) async fn standing(home: &Path) -> (crate::queue::Runtime, impl Sized + use<>) {
    let (queue, registry, kept) = served(home).await;
    (queue, (registry, kept))
}

/// `standing`, and the routes it answers.
pub(in crate::queue) async fn served(home: &Path) -> (crate::queue::Runtime, Registry, impl Sized + use<>) {
    let setup = kuvo_setup::SetupRuntime::prepare(home, "Test".into(), false, None)
        .await.unwrap().start_resident(None).unwrap();
    let bootstrap = Devices::load(home, "Test".into(), ComputerKind::Machine).await.unwrap();
    let peers = ResidentPeers::start(home, bootstrap.roster, None, None, Arc::new(system_clock)).await.unwrap();
    let accepted = setup.handle();
    let owners = ownership::Handle::new(peers.reader(), None, bootstrap.devices, move || accepted.ownership_state());
    let memory = kuvo_peers::memory_read::Handle::new(peers.reader(), None, || None);
    let mut registry = Registry::new();
    let engine = Engine::new(home.to_owned(), Default::default()).unwrap();
    let sessions = engine.register(&mut registry);
    let queue = crate::queue::register(&mut registry, home, sessions, engine, setup.handle(),
        crate::queue::Network { peers: peers.reader(), relay: None, owners, memory }).await.unwrap();
    queue.load(Default::default()).await.unwrap();
    (queue, registry, (setup, peers))
}

/// What waits for the main goes on waiting, as while the main is away.
pub(in crate::queue) fn main_away(queue: &crate::queue::Runtime) {
    queue.start_link().0.sending_waiting.store(true, std::sync::atomic::Ordering::Release);
}

/// A deleted item's receipt shuts its ID out for good, so only an item that really goes gets one:
/// not one another program brought back, before its expiry or as it's made.
#[tokio::test]
async fn an_item_brought_back_outside_neither_expires_nor_is_shut_out() {
    for point in [None, Some("planned"), Some("drafted")] {
        let folder = tempfile::tempdir().unwrap();
        let before = Store::new(folder.path());
        files::write_atomic(&before.root.join("model.json"), br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#).unwrap();
        let now = kuvo_store::now_ms();
        let id = "wqi_00000000000000000001";
        let stamp = json!({"at":now,"by":{"user":true}});
        let deleted = json!({"id":id,"number":1,"title":"Deleted","status":"todo","created":stamp,"updated":stamp,"removed":stamp});
        copies::save_local_owner(&before, "usr_you", &[], std::slice::from_ref(&deleted)).unwrap();
        let (queue, _kept) = standing(folder.path()).await;
        let writer = queue.start_link().0;
        let store = writer.store.clone();
        assert!(store.shared_items().unwrap()[0].removed.is_some());

        let file = store.root.join("queues").join(storage::item_name("usr_you", id));
        let saved = {
            let file = file.clone();
            move |removed: Option<&Value>| {
                let mut record: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
                let row = record["items"][0].as_object_mut().unwrap();
                match removed {
                    Some(stamp) => drop(row.insert("removed".into(), stamp.clone())),
                    None => drop(row.remove("removed")),
                }
                fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();
            }
        };
        // (Asked as it'll be in a month, so nothing else here finds it due.)
        let expire = async || {
            let writer = writer.clone();
            let result = tokio::task::spawn_blocking(move || writer.expire_deleted(now + fences::RETAIN_DELETED + 60_000)).await.unwrap();
            assert!(result.is_ok(), "brought back at {point:?}");
        };
        let bring_back = saved.clone();
        let begun = Arc::new(std::sync::atomic::AtomicBool::new(false));
        match point {
            None => {
                bring_back(None);
                let begun = begun.clone();
                storage::kill::at(&store.root, move |_| begun.store(true, std::sync::atomic::Ordering::SeqCst));
            }
            Some(point) => storage::kill::once(&store.root, point, 1, move || bring_back(None)),
        }
        expire().await;
        // (A crash once its going had begun would leave its receipt.)
        assert!(!begun.load(std::sync::atomic::Ordering::SeqCst), "its going began");
        assert!(file.exists(), "brought back at {point:?}");
        assert!(store.shared_items().unwrap()[0].removed.is_none(), "brought back at {point:?}");
        assert!(!has_deleted_receipt(&store, id).unwrap(), "brought back at {point:?}");

        // Deleted again, it goes, and its ID with it.
        saved(Some(&stamp));
        memory::look_again(&store.root);
        assert!(store.shared_items().unwrap()[0].removed.is_some());
        expire().await;
        assert!(!file.exists());
        assert!(has_deleted_receipt(&store, id).unwrap());
    }
}
