//! Counts derived from the same local snapshot as the session list.

use std::{path::Path, sync::Arc};

use kuvo_protocol::routes::{get_kuvo_waiting as read, get_kuvo_waiting_events as events};
use kuvo_server::{Access, JsonLine, Registry, RouteReply};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{Engine, LocalSessions, session_list::Snapshot};

/// Current asking activity reported by peers. The work runtime filters away
/// computers and superseded copies before publishing this snapshot.
#[derive(Clone, PartialEq, Eq)]
pub struct PeerWaiting {
    pub session: String,
    pub line: Vec<String>,
    pub bot: Option<String>,
}

impl Engine {
    pub fn with_peer_waiting(mut self, activity: watch::Receiver<Arc<Vec<PeerWaiting>>>) -> Self {
        self.peer_waiting = Some(activity);
        self
    }

    /// The Work Queue's store counts its own items, as it keeps them read: the waiting count
    /// doesn't read every item's file for each count (#5260).
    pub fn attach_queue_items(&self, items: Arc<dyn QueueItems>) {
        let _ = self.queue_items.set(items);
    }

    /// Counts cannot say zero until the resident's Work Queue has been opened.
    pub fn queue_items_ready(&self) -> Result<(), kuvo_server::Refusal> {
        self.queue_items.get().map_or(Ok(()), |items| items.ready())
    }
}

/// The Work Queue's items as this computer keeps them.
pub trait QueueItems: Send + Sync {
    fn ready(&self) -> Result<(), kuvo_server::Refusal> { Ok(()) }
    /// Told after each change of them.
    fn changes(&self) -> watch::Receiver<u64>;
    /// How many open items need you, or are linked to a conversation `asking` says asks; none
    /// when they can't be read just now. May block on the disk.
    fn waiting(&self, asking: &dyn Fn(&str) -> bool) -> Option<usize>;
}

/// An open item that needs you, or that a conversation asking is linked to, counts.
pub fn queue_item_waits(
    status: &str,
    removed: bool,
    mut sessions: impl Iterator<Item = impl AsRef<str>>,
    asking: &dyn Fn(&str) -> bool,
) -> bool {
    let open = !matches!(status, "done" | "canceled") && !removed;
    open && (status == "needs-you"
        || sessions.any(|session| {
            let session = session.as_ref();
            prefixed_id(session, "ses_", 1..=60, |ch| ch.is_ascii_alphanumeric()) && asking(session)
        }))
}

fn prefixed_id(
    value: &str,
    prefix: &str,
    size: std::ops::RangeInclusive<usize>,
    valid: impl Fn(u8) -> bool,
) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|rest| size.contains(&rest.len()) && rest.bytes().all(valid))
}

async fn queue_waiting(
    items: Option<Arc<dyn QueueItems>>,
    list: Option<Arc<Snapshot>>,
) -> Result<usize, kuvo_server::Refusal> {
    let Some(items) = items else { return Ok(0) };
    items.ready()?;
    let counted = tokio::task::spawn_blocking(move || {
        items.waiting(&|session| list.as_deref().is_some_and(|list| list.asking(session)))
    })
    .await;
    counted.ok().flatten().ok_or_else(|| kuvo_server::Refusal::new(
        http::StatusCode::SERVICE_UNAVAILABLE, "The Work Queue couldn’t be read. Try again in a moment.",
    ))
}

async fn bot_count(folder: &Path, list: Option<&Snapshot>, peers: &[PeerWaiting]) -> usize {
    let mut asking = 0;
    for (session, id) in crate::session_list::saved_bot_sessions(folder).await {
        let local = list.is_some_and(|list| list.bot_waits(&session, &id));
        let away = peers.iter().any(|activity| {
            !list.is_some_and(|list| list.has_local(&activity.session))
                && (activity.session == session
                    || activity.line.contains(&session)
                    || activity.bot.as_deref() == Some(&id))
        });
        if local || away {
            asking += 1;
        }
    }
    asking
}

async fn counts(
    home: &Path,
    items: Option<Arc<dyn QueueItems>>,
    list: Option<Arc<Snapshot>>,
    peers: &[PeerWaiting],
) -> Result<read::Status200, kuvo_server::Refusal> {
    let bots = home.join("bots");
    let (bots, queue) = tokio::join!(
        bot_count(&bots, list.as_deref(), peers),
        queue_waiting(items, list.clone())
    );
    let list = list.as_deref();
    Ok(read::Status200 {
        sessions: list.map_or(0, Snapshot::waiting_sessions).into(),
        bots: bots.into(),
        queue: queue?.into(),
        dock: None,
        pending_computers: None,
    })
}

impl Engine {
    async fn waiting_list(
        &self,
        list: &mut LocalSessions,
        cancel: &CancellationToken,
    ) -> Option<Arc<Snapshot>> {
        match list.snapshot_now() {
            Some(snapshot) => Some(snapshot),
            None => list.current(cancel).await.ok(),
        }
    }

    /// The Helper reads the same list and counts as the Waiting route, from one snapshot.
    pub async fn waiting_snapshot(
        &self,
        list: &mut LocalSessions,
        cancel: &CancellationToken,
    ) -> Result<(crate::SessionCatalog, read::Status200), kuvo_server::Refusal> {
        let snapshot = self.waiting_list(list, cancel).await;
        let peers = self
            .peer_waiting
            .as_ref()
            .map(|activity| activity.borrow().clone())
            .unwrap_or_default();
        let catalog = crate::SessionCatalog::of(snapshot.clone());
        Ok((catalog, counts(&self.home, self.queue_items.get().cloned(), snapshot, &peers).await?))
    }
}

pub(crate) fn register(engine: &Engine, list: LocalSessions, routes: &mut Registry) {
    let session_list = list.clone();
    let here = engine.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let mut list = session_list.clone();
        let engine = here.clone();
        async move {
            engine.queue_items_ready()?;
            let snapshot = engine.waiting_list(&mut list, &call.cancel).await;
            let peers = engine
                .peer_waiting
                .as_ref()
                .map(|activity| activity.borrow().clone())
                .unwrap_or_default();
            Ok(RouteReply::json::<200>(
                counts(&engine.home, engine.queue_items.get().cloned(), snapshot, &peers).await?,
            ))
        }
    });

    let home = engine.home.clone();
    let activity = engine.peer_waiting.clone();
    let here = engine.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let home = home.clone();
        let mut list = list.clone();
        let mut activity = activity.clone();
        let engine = here.clone();
        async move {
            engine.queue_items_ready()?;
            let _ = engine.waiting_list(&mut list, &call.cancel).await;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut last = None;
                let hub = kuvo_os::watch::WatchHub::default();
                let mut queue = engine.queue_items.get().map(|items| items.changes());
                let mut bots = kuvo_os::watch::FileSet::new(hub);
                bots.set_child_files(home.join("bots"), ["bot.json", "session"]);
                loop {
                    let snapshot = list.snapshot_now();
                    let peers = activity.as_ref().map(|activity| activity.borrow().clone()).unwrap_or_default();
                    let Ok(current) = counts(&home, engine.queue_items.get().cloned(), snapshot, &peers).await else { break };
                    if last.as_ref() != Some(&current) {
                        yield JsonLine::new(current.clone())?;
                        last = Some(current);
                    }
                    tokio::select! {
                        changed = list.changed_beyond_moments() => if !changed { break; },
                        changed = async {
                            match &mut activity {
                                Some(activity) => activity.changed().await,
                                None => std::future::pending().await,
                            }
                        } => if changed.is_err() { activity = None; },
                        () = call.cancel.cancelled() => break,
                        changed = async {
                            match &mut queue {
                                Some(queue) => queue.changed().await,
                                None => std::future::pending().await,
                            }
                        } => if changed.is_err() { queue = None; },
                        _ = bots.changed() => {},
                    }
                }
            }))
        }
    });
}
