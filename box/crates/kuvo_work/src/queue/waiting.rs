//! Publish the Work Queue's waiting candidates to setup lists. The list resident
//! joins their session IDs with current asking facts, without reading the database. Each computer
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
    // (Who asks is counted by itself, as it is: not by what the items show for it.)
    let local = store.kept_items()?;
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
/// the store's items as last read, read again only after the queue changed (#5260).
pub(super) struct Kept(pub Store);

impl kuvo_engine::QueueItems for Kept {
    fn ready(&self) -> Result<(), kuvo_server::Refusal> {
        self.0.check_ready().map_err(super::routes::storage_refusal)
    }
    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        super::changes()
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
        let mut views = peers.reader();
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
            // Only a change to membership or the queue can change these candidates.
            // Session asks are counted from the setup's live session list independently.
            loop {
                tokio::select! {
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

/// The waiting count from the store's items, right after each kind of change.
#[cfg(test)]
mod counted_tests {
    use super::{super::{copies::files::Row, saved::Place}, *};
    use kuvo_engine::QueueItems;
    use serde_json::json;

    #[test]
    fn the_count_follows_each_change_to_the_items() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let save = |n: usize, status: &str, sessions: &[&str], removed: bool| {
            let mut item = json!({
                "id": format!("wqi_{n:020}"), "title": format!("Item {n}"), "status": status,
                "created": {"at": n, "by": {"user": true}}, "updated": {"at": n, "by": {"user": true}},
                "sessions": sessions.iter().map(|session| json!({"session": session})).collect::<Vec<_>>(),
            });
            if removed { item["removed"] = json!({"at": 20, "by": {"user": true}}) }
            store.save_items(Place::Own, vec![Row::new("usr_you", item)], Vec::new()).unwrap();
        };
        let kept = Kept(store.clone());
        let count = || kept.waiting(&|session| session == "ses_asking").unwrap();
        assert_eq!(count(), 0);
        // Added: one needing you, one linked to a conversation that asks, one to one that doesn't.
        save(1, "needs-you", &[], false);
        save(2, "todo", &["ses_asking"], false);
        save(3, "todo", &["ses_quiet"], false);
        assert_eq!(count(), 2);
        // Edited: the conversation asking unlinked.
        save(2, "todo", &[], false);
        assert_eq!(count(), 1);
        // Its status changed: done, and the other now needs you.
        save(1, "done", &[], false);
        save(3, "needs-you", &["ses_quiet"], false);
        assert_eq!(count(), 1);
        save(3, "needs-you", &["ses_quiet"], true);
        assert_eq!(count(), 0);
        // Its asks as the conversation list says now, not as when the items were read.
        save(2, "todo", &["ses_later"], false);
        assert_eq!(count(), 0);
        assert_eq!(kept.waiting(&|session| session == "ses_later"), Some(1));
    }
}
