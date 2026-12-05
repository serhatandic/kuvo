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
                    Retries::log(retries.succeeded(jiff::Timestamp::now().as_millisecond()));
                    peers.queue_waiting(waiting).await;
                }
                Ok(Err(error)) => Retries::log(retries.failed(&error, jiff::Timestamp::now().as_millisecond())),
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
