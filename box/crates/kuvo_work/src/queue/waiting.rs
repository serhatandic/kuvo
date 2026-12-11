//! Publish the Work Queue's waiting candidates to setup lists. The list resident
//! joins their session IDs with current asking facts, without reading queue files. Each computer
//! counts the whole queue: the main's, or its copy of it (#5340).

use super::{
    retries::Retries,
    sessions::Sessions,
    status,
    store::{Error, Store},
    told,
};
use kuvo_engine::LocalSessions;
use kuvo_peers::{
    directory::ComputerKey,
    lists::{QueueWaiting, QueueWaitingItem},
    setup_lists::{ResidentPeers, View},
};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};
use tokio::task::JoinHandle;

fn candidate(status: &str, links: &[Value]) -> Option<QueueWaitingItem> {
    if status::closed(status) {
        return None;
    }
    let needs_you = status == "needs-you";
    let sessions = links
        .iter()
        .filter_map(|link| link["session"].as_str())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    (needs_you || !sessions.is_empty()).then_some(QueueWaitingItem {
        needs_you,
        sessions,
    })
}

fn read(
    store: &Store,
    sessions: &LocalSessions,
    view: &View,
    now: i64,
) -> Result<QueueWaiting, Error> {
    let local = store.items()?;
    let elsewhere = told::items_elsewhere(
        store,
        &local,
        view,
        "all",
        &Sessions::read(sessions),
        &[],
        now,
    )?;
    let mut items: Vec<_> = local
        .iter()
        .filter(|item| item.removed.is_none())
        .filter_map(|item| candidate(&item.status, &item.sessions))
        .chain(elsewhere.items.iter().filter_map(|item| {
            candidate(
                item["status"].as_str()?,
                super::store::array(item.get("sessions")),
            )
        }))
        .collect();
    // Only what can change the count is published, in a stable order.
    items.sort();
    // (Counted here whole: the main's items, and each computer's that hasn't sent its own to the
    // main yet, as it last told them. A computer on this version keeps none of its own.)
    let copies = elsewhere
        .computers
        .iter()
        .filter_map(|computer| kuvo_wire::keys::decode_exact(computer["key"].as_str()?))
        .chain(view.roster.members.iter().filter(|member| view.advertises(&member.key, super::items::MOVE_FEATURE)).map(|member| member.key))
        .chain(super::copies::files::read_mark(store).and_then(|mark| kuvo_wire::keys::decode_exact(&mark.main)))
        .collect();
    Ok(QueueWaiting { items, copies })
}

/// The waiting count's view of the items this computer keeps (`kuvo/waiting`, the Helper's menu):
/// the store's items as last read, read again only after a queue file changed (#5260).
pub(super) struct Kept(pub Store);

impl kuvo_engine::QueueItems for Kept {
    fn ready(&self) -> Result<(), kuvo_server::Refusal> {
        self.0.check_ready().map_err(super::routes::storage_refusal)
    }
    fn waiting(&self, asking: &dyn Fn(&str) -> bool) -> Option<usize> {
        let items = self.0.shared_items().ok()?;
        Some(
            items
                .iter()
                .filter(|item| {
                    kuvo_engine::queue_item_waits(
                        &item.status,
                        item.removed.is_some(),
                        item.sessions.iter().filter_map(|link| link["session"].as_str()),
                        asking,
                    )
                })
                .count(),
        )
    }
}

fn members(view: &View) -> BTreeSet<ComputerKey> {
    view.roster
        .members
        .iter()
        .map(|member| member.key)
        .collect()
}

pub(super) fn follow(
    store: Store,
    sessions: LocalSessions,
    peers: Arc<ResidentPeers>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        if store.wait_ready().await.is_err() { return; }
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_targets(
            Vec::new(),
            vec![
                (store.root.join("queues"), false),
                (store.root.join("peers"), false),
            ],
        );
        let mut views = peers.reader();
        // (Its own writes too: the copy of the main's items and what waits for it, as well.)
        let mut written = super::store::writes();
        let mut retries = Retries::new("Work Queue waiting counts");
        loop {
            let view = views.view();
            let listed_members = members(&view);
            let mut roster = view.roster.clone();
            let now = views.now();
            let (store, sessions) = (store.clone(), sessions.clone());
            match tokio::task::spawn_blocking(move || read(&store, &sessions, &view, now)).await {
                Ok(Ok(waiting)) => {
                    Retries::log(retries.succeeded(kuvo_store::now_ms()));
                    peers.queue_waiting(waiting).await;
                }
                Ok(Err(error)) => Retries::log(retries.failed(&error, kuvo_store::now_ms())),
                Err(error) => eprintln!("Reading Work Queue waiting counts: {error}"),
            }
            // Only a change to membership or queue files can change these candidates.
            // Session asks are counted from the setup's live session list independently.
            loop {
                tokio::select! {
                    _ = files.changed() => break,
                    _ = written.changed() => break,
                    changed = views.changed() => {
                        if changed.is_err() { return; }
                        let current = views.view();
                        if !Arc::ptr_eq(&roster, &current.roster) {
                            if members(&current) != listed_members { break; }
                            roster = current.roster.clone();
                        }
                    }
                }
            }
        }
    })
}

/// The waiting count from the store's items: right after each kind of change, made here or
/// written by another computer's copy, and what it costs at 1,000 items (#5260).
#[cfg(test)]
mod counted_tests {
    use super::{super::storage, *};
    use kuvo_engine::QueueItems;
    use kuvo_store::files;
    use serde_json::json;

    fn queue() -> (tempfile::TempDir, Store) {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        files::write_atomic(
            &store.root.join("model.json"),
            br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#,
        )
        .unwrap();
        (home, store)
    }

    fn item(n: usize, status: &str, sessions: &[&str]) -> Value {
        json!({
            "id": format!("wqi_{n:020}"), "title": format!("Item {n}"), "status": status,
            "body": "A realistic description. ".repeat(16),
            "created": {"at": n, "by": {"user": true}}, "updated": {"at": n, "by": {"user": true}},
            "sessions": sessions.iter().map(|session| json!({"session": session})).collect::<Vec<_>>(),
        })
    }

    /// Saves the owner's items as this computer's writers do.
    fn save(store: &Store, before: &[Value], after: &[Value]) {
        let patch = storage::OwnerPatch::between(before, after).unwrap();
        storage::apply_patch(&store.root.join("queues"), "usr_you", &patch).unwrap();
    }

    #[test]
    fn the_count_follows_each_change_to_the_items() {
        let (_home, store) = queue();
        let kept = Kept(store.clone());
        let count = || kept.waiting(&|session| session == "ses_asking").unwrap();
        assert_eq!(count(), 0);
        // Added: one needing you, one linked to a conversation that asks, one to one that doesn't.
        let mut items = vec![
            item(1, "needs-you", &[]),
            item(2, "todo", &["ses_asking"]),
            item(3, "todo", &["ses_quiet"]),
        ];
        save(&store, &[], &items);
        assert_eq!(count(), 2);
        // Edited: the conversation asking unlinked.
        let before = items.clone();
        items[1]["sessions"] = json!([]);
        items[1]["updated"]["at"] = 10.into();
        save(&store, &before, &items);
        assert_eq!(count(), 1);
        // Its status changed: done, and the other now needs you.
        let before = items.clone();
        items[0]["status"] = "done".into();
        items[2]["status"] = "needs-you".into();
        save(&store, &before, &items);
        assert_eq!(count(), 1);
        // Removed.
        let before = items.clone();
        items[2]["removed"] = json!({"at": 20, "by": {"user": true}});
        save(&store, &before, &items);
        assert_eq!(count(), 0);
        // Written by another computer's copy, not by this program: read again all the same.
        let file = store.root.join("queues").join(format!(
            "usr_you~{}.json",
            hex::encode(items[1]["id"].as_str().unwrap())
        ));
        let synced = String::from_utf8(std::fs::read(&file).unwrap())
            .unwrap()
            .replace(r#""status":"todo""#, r#""status":"needs-you""#);
        assert!(synced.contains("needs-you"), "{synced}");
        files::write_atomic(&file, synced.as_bytes()).unwrap();
        assert_eq!(count(), 1);
        // Its asks as the conversation list says now, not as when the items were read.
        items[1]["status"] = "todo".into();
        let before = items.clone();
        items[1]["sessions"] = json!([{"session": "ses_later"}]);
        save(&store, &before, &items);
        assert_eq!(count(), 0);
        assert_eq!(kept.waiting(&|session| session == "ses_later"), Some(1));
    }

    /// Both ways of counting, on the same files: the store's items (attached) and the files alone
    /// (before it's attached, or when it can't read them just now).
    async fn both(store: &Store) -> (usize, usize) {
        let kept = Kept(store.clone()).waiting(&|_| false).unwrap_or(usize::MAX);
        (kept, kuvo_engine::queue_count_from_files(&store.root.join("queues")).await)
    }

    fn owner_file(store: &Store, owner: &str, items: &[Value]) {
        super::super::store::write(
            &store.root.join("queues").join(format!("{owner}.json")),
            super::super::store::QUEUE,
            kuvo_store::format::Fields::from_iter([
                ("owner".into(), owner.into()),
                ("items".into(), items.to_vec().into()),
            ]),
        )
        .unwrap();
    }

    /// An item's file written beside its owner's, as the split layout keeps one.
    fn item_file(store: &Store, owner: &str, item: &Value) {
        let id = item["id"].as_str().unwrap();
        files::write_atomic(
            &store.root.join("queues").join(format!("{owner}~{}.json", hex::encode(id))),
            &serde_json::to_vec(&json!({"formatVersion": 1, "owner": owner, "items": [item]})).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn the_store_counts_as_the_files_do_in_every_layout() {
        // Split: a header and one file per item.
        let (_home, store) = queue();
        save(&store, &[], &[item(1, "needs-you", &[]), item(2, "todo", &[]), item(3, "needs-you", &[])]);
        assert_eq!(both(&store).await, (2, 2));
        // One owner file, with an item's file staged beside it by a cut migration: the owner's
        // own list is the truth.
        let (_home, store) = queue();
        owner_file(&store, "usr_you", &[item(1, "needs-you", &[])]);
        item_file(&store, "usr_you", &item(1, "done", &[]));
        item_file(&store, "usr_you", &item(2, "needs-you", &[]));
        assert_eq!(both(&store).await, (1, 1));
        // An item file whose owner has no header belongs to no queue.
        let (_home, store) = queue();
        save(&store, &[], &[item(1, "todo", &[])]);
        item_file(&store, "ses_gone", &item(2, "needs-you", &[]));
        assert_eq!(both(&store).await, (0, 0));
        // The same item in two owners' files, changed at the same moment: the later file's.
        let (_home, store) = queue();
        owner_file(&store, "ses_first", &[item(1, "done", &[])]);
        owner_file(&store, "usr_you", &[item(1, "needs-you", &[])]);
        assert_eq!(both(&store).await, (1, 1));
        // Changed later in the earlier file: that one.
        let mut later = item(1, "done", &[]);
        later["updated"]["at"] = 50.into();
        owner_file(&store, "ses_first", &[later]);
        assert_eq!(both(&store).await, (0, 0));
        // A computer whose own items went to the main: they're the main's, counted there.
        let (_home, store) = queue();
        save(&store, &[], &[item(1, "needs-you", &[])]);
        assert_eq!(both(&store).await, (1, 1));
        files::write_atomic(&store.root.join("moved.json"), b"{}").unwrap();
        assert_eq!(both(&store).await, (0, 0));
    }

    /// `cargo test -p kuvo_work --lib queue::waiting::counted_tests::cost -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn cost_of_counting_1000_items_from_the_store() {
        let (_home, store) = queue();
        let items: Vec<_> = (0..1000)
            .map(|n| item(n, if n % 10 == 0 { "needs-you" } else { "todo" }, &["ses_quiet"]))
            .collect();
        save(&store, &[], &items);
        let kept = Kept(store.clone());
        assert_eq!(kept.waiting(&|_| false), Some(100));
        let rounds = 20;
        let started = std::time::Instant::now();
        for _ in 0..rounds {
            assert_eq!(kept.waiting(&|_| false), Some(100));
        }
        println!("queue count from the store: {:?} per count of 1,000 items", started.elapsed() / rounds);
    }
}
