//! A real queue at work, for the tests that need one.

use super::*;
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

#[tokio::test]
async fn only_an_issue_that_lost_a_queue_number_gets_a_replacement() {
    use crate::queue::copies::files::{Row, merge_own};
    let home = tempfile::tempdir().unwrap();
    let (runtime, _kept) = standing(home.path()).await;
    let writer = runtime.start_link().0;
    // A main which has taken over and already holds a block of numbers.
    if let Role::Main { setup, term } = writer.copies.role() {
        use crate::queue::copies::files::{write_main, MainMark};
        write_main(&writer.store, &MainMark { setup, term, ready: true, ..Default::default() }).unwrap();
    }
    writer.store.put_state(state::NUMBERS, &json!({"leases":[[4, 53]],"next":54})).unwrap();
    let item = |letter: &str, at, issue| {
        let stamp = json!({"at":at,"by":{"user":true}});
        let mut row =
            json!({"id":format!("wqi_{}",letter.repeat(20)),"title":"Test","status":"todo","created":stamp,"updated":stamp});
        if issue {
            row["source"] = json!({"kind":"github","ref":format!("gh:sample/project#{at}")});
        }
        if at < 3 {
            row["number"] = json!(3);
        }
        Row::new("usr_you", row)
    };
    merge_own(
        &writer.store,
        vec![item("a", 1, false), item("b", 2, true), item("c", 3, true)],
    )
    .unwrap();
    let before = writer.store.shared_items().unwrap();
    let issue = before.iter().find(|item| item.id == format!("wqi_{}", "b".repeat(20))).unwrap();
    assert!(issue.source().is_some() && issue.number.is_none(), "{:?}", issue.saved);
    assert!(writer.waiting().await.unwrap(), "{:?} {:?}", writer.copies.role(), issue.saved);
    writer.number_waiting(None).await.unwrap();
    let mut items = writer.store.shared_items().unwrap().to_vec();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(items[0].number, Some(3.));
    assert_eq!(items[1].number, Some(4.), "{:?}", items[1].saved);
    assert!(items[2].number.is_none());
}
