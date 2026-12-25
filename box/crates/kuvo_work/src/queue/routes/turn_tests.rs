//! The queue's turn is only ever held by a thread at work.

use super::{line_tests::ask, *};
use crate::queue::{copies::files as copies, items::served::served, saved::Place};
use kuvo_server::LineTiming;
use kuvo_store::locks::Turn;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// With one thread for everything that blocks, whatever else gets that thread finds the queue's turn
/// free: a change that took its turn and then waited for a thread would keep it for as long as the
/// thread is taken.
#[test]
fn the_queue_is_never_held_while_waiting_for_a_thread() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
    runtime.block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path());
        let id = "wqi_00000000000000000000";
        let stamp = json!({"at": 1, "by": {"user": true}});
        // (Without a number: the main gives it one as it starts.)
        let row = json!({"id": id, "order": 0, "title": "Kept", "created": stamp, "updated": stamp, "status": "todo"});
        store.save_items(Place::Own, vec![copies::Row { owner: "usr_you".into(), item: row }], Vec::new()).unwrap();

        // The rest of what the thread is for: always a job in line behind the one at work.
        let (done, held, looked) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let others: Vec<_> = (0..2).map(|_| {
            let (path, done, held, looked) = (store.root.join(".turn"), done.clone(), held.clone(), looked.clone());
            tokio::spawn(async move {
                while !done.load(Ordering::Acquire) {
                    let (path, held, looked) = (path.clone(), held.clone(), looked.clone());
                    tokio::task::spawn_blocking(move || {
                        looked.fetch_add(1, Ordering::Relaxed);
                        if Turn::take(&path, Duration::from_secs(1)).is_err() { held.fetch_add(1, Ordering::Relaxed); }
                    }).await.unwrap();
                }
            })
        }).collect();

        let changed = tokio::time::timeout(Duration::from_secs(60), async {
            let (_queue, routes, _kept) = served(folder.path()).await;
            let routes = routes.build(LineTiming::default());
            let shown = || store.shared_items().unwrap().iter().find(|item| item.id == id).and_then(|item| item.number);
            while !copies::read_main(&store).is_some_and(|main| main.ready) || shown().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let item = format!("kuvo/work-queue/items/{id}");
            ask(&routes, http::Method::POST, "kuvo/work-queue/items", json!({"operation": "first", "title": "Added"})).await;
            ask(&routes, http::Method::PATCH, &item, json!({"title": "Changed"})).await;
            ask(&routes, http::Method::DELETE, &item, json!({})).await;
            ask(&routes, http::Method::POST, &format!("{item}/restore"), json!({})).await;
            // (Its own number, past the first fifty: those are the main's to give out by now.)
            ask(&routes, http::Method::POST, "kuvo/work-queue/import", json!({"owner": "usr_you", "texts": ["- #60 Imported"]})).await;
            store.shared_items().unwrap().iter().map(|item| (item.title.to_string(), item.number)).collect::<Vec<_>>()
        }).await;
        done.store(true, Ordering::Release);
        for other in others { other.await.unwrap(); }

        assert_eq!(held.load(Ordering::Relaxed), 0, "times the turn was kept by one waiting for the thread ({changed:?})");
        let changed = changed.expect("the queue never got through its changes");
        assert!(looked.load(Ordering::Relaxed) > 10);
        assert_eq!(changed.len(), 3, "{changed:?}");
        assert!(changed.iter().all(|(_, number)| number.is_some()), "{changed:?}");
        assert!(changed.iter().any(|(title, number)| title == "Imported" && *number == Some(60.0)), "{changed:?}");
    });
}
