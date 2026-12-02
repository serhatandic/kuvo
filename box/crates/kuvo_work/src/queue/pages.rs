//! What another computer shows of this one's Work Queue, asked of this one: its own items as the
//! view asks for them (whose, searched, filtered), sorted here as every list sorts them, each
//! status as far down as it's shown, and its counts of all of it. Nothing is copied whole and
//! nothing is cut silently: a view lists each status as far as it was asked to, and says how many
//! more there are (`more`), so the app asks for more as it scrolls.

use super::{
    labels,
    refs::References,
    routes::blocking,
    sessions::Sessions,
    store::{self, Store},
    told,
    view::{self, Query},
};
use kuvo_engine::LocalSessions;
use kuvo_peers::{
    directory::ComputerKey,
    memory_read::{Answer, Handle, Kind, Read, Standing},
    setup_lists::Reader,
};
use kuvo_setup::{QueueLabel, SetupHandle};
use kuvo_wire::keys::encode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

pub(super) use kuvo_peers::WORK_QUEUE_PAGES as FEATURE;
/// The read another computer asks this one for (`item` is always [`ITEM`]).
pub(super) const AREA: &str = "work-queue.list";
const ITEM: &str = "list";
/// How long a computer that answers reads may take to answer a view: one that doesn't is shown
/// from its summary meanwhile.
const ASKING: Duration = Duration::from_secs(5);
/// For a view a long way down (or of everything): more rows, more time.
const ASKING_DEEP: Duration = Duration::from_secs(20);
/// The most an answer holds, in bytes of rows, well inside what a reply can carry: past it, the
/// longest lists end earlier, and their counts still say how many more there are.
const ANSWER_BYTES: usize = 4_000_000;
/// The views kept as answered, until the computer tells of a change: a few, each of a few pages.
const KEPT: usize = 16;
const KEPT_ROWS: usize = 2_000;

/// A computer's counts of the whole of a view of its items, as it counted them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub(super) struct Totals {
    #[serde(default)]
    pub open: usize,
    #[serde(default)]
    pub open_total: Option<usize>,
    #[serde(default)]
    pub labels_open: BTreeMap<String, usize>,
    #[serde(default)]
    pub selected_statuses: Option<BTreeMap<String, usize>>,
    #[serde(default)]
    pub statuses: BTreeMap<String, usize>,
    #[serde(default)]
    pub priorities: BTreeMap<String, usize>,
    #[serde(default)]
    pub labels: BTreeMap<String, usize>,
    #[serde(default)]
    pub sources: BTreeMap<String, usize>,
    #[serde(default)]
    pub removed: usize,
}

impl Totals {
    pub fn all(&self) -> usize {
        self.selected_statuses.as_ref().unwrap_or(&self.statuses).values().sum()
    }
}

/// What a computer answered for a view of its items.
#[derive(Debug, Default)]
pub(super) struct Page {
    pub items: Vec<Value>,
    pub removed: Vec<Value>,
    pub owners: Vec<Value>,
    pub labels: Vec<QueueLabel>,
    pub totals: Totals,
}

/// The computers that answered for a view, by key.
pub(super) type Answered = HashMap<ComputerKey, Arc<Page>>;

/// A computer's summary as last kept here (its size, and when): a view it answered is kept until
/// it tells of a change, or this computer changes one of its items there.
type Told = (u64, SystemTime);

#[derive(Clone)]
pub struct Pages {
    pub(super) store: Store,
    pub(super) refs: Arc<References>,
    pub(super) sessions: LocalSessions,
    pub(super) setup: SetupHandle,
    pub(super) peers: Reader,
    pub(super) transport: Handle,
    kept: Arc<Mutex<HashMap<(ComputerKey, String), (Told, Arc<Page>)>>>,
}

impl Pages {
    pub(super) fn new(
        store: Store,
        refs: Arc<References>,
        sessions: LocalSessions,
        setup: SetupHandle,
        peers: Reader,
        transport: Handle,
    ) -> Self {
        Self {
            store,
            refs,
            sessions,
            setup,
            peers,
            transport,
            kept: Arc::default(),
        }
    }

    /// Asks each other computer the view is of, and that answers now, for what it shows of it:
    /// together, each once. One that doesn't answer is left out (its summary shows it).
    pub(super) async fn ask(&self, query: &Query) -> Answered {
        let view = self.peers.view();
        let wanted: Vec<ComputerKey> = view
            .roster
            .members
            .iter()
            .map(|member| member.key)
            // (The main's items are in this computer's copy: it isn't asked for them.)
            .filter(|key| crate::queue::copies::files::read_mark(&self.store).is_none_or(|mark| mark.main != encode(key)))
            .filter(|key| query.asks(&encode(key)))
            .filter(|key| self.transport.standing(*key, FEATURE) == Standing::Ready)
            .collect();
        if wanted.is_empty() {
            return Answered::new();
        }
        let wire = query.wire();
        let wait = if query.deep() { ASKING_DEEP } else { ASKING };
        let store = self.store.clone();
        let asked = wanted.clone();
        let told = tokio::task::spawn_blocking(move || {
            asked
                .into_iter()
                .map(|key| (key, told::edition(&store, &key)))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut answered = Answered::new();
        let mut asking = tokio::task::JoinSet::new();
        for (key, told) in told {
            let kept = self.kept.lock().expect("kept views").get(&(key, wire.clone())).cloned();
            if let (Some(told), Some((was, page))) = (&told, kept)
                && *told == was
            {
                answered.insert(key, page);
                continue;
            }
            let transport = self.transport.clone();
            let read = Read {
                area: Some(AREA.into()),
                item: ITEM.into(),
                kind: Kind::Record,
                body: Some(Map::from_iter([("query".to_owned(), Value::from(wire.clone()))])),
            };
            let query = query.clone();
            let now = self.peers.now();
            asking.spawn(async move {
                let read_page = async {
                    let Ok(Ok(Answer { status: 200, value })) =
                        tokio::time::timeout(wait, transport.request(key, read)).await
                    else { return None };
                    let mut received = page(&value, now)?;
                    if query.has_status_filter() && received.totals.selected_statuses.is_none()
                        && !view::narrow_legacy_page(&mut received, &query)
                    {
                        // An old peer ignored the status filter and paged before we could
                        // apply it. Read the matching rows whole once, if they fit.
                        let read = Read {
                            area: Some(AREA.into()),
                            item: ITEM.into(),
                            kind: Kind::Record,
                            body: Some(Map::from_iter([("query".to_owned(), Value::from(query.unpaged_wire()))])),
                        };
                        let Ok(Ok(Answer { status: 200, value })) =
                            tokio::time::timeout(ASKING_DEEP, transport.request(key, read)).await
                        else { return None };
                        let mut whole = page(&value, now)?;
                        if !view::narrow_legacy_page(&mut whole, &query) {
                            // Too large even without paging: the existing shared-summary
                            // fallback reports how much of the legacy queue was left out.
                            return None;
                        }
                        received = whole;
                    }
                    Some(received)
                };
                (key, told, read_page.await)
            });
        }
        while let Some(done) = asking.join_next().await {
            let Ok((key, told, Some(received))) = done else {
                continue;
            };
            let page = Arc::new(received);
            if let Some(told) = told.filter(|_| page.items.len() + page.removed.len() <= KEPT_ROWS) {
                let mut kept = self.kept.lock().expect("kept views");
                if kept.len() >= KEPT
                    && let Some(oldest) = kept.iter().min_by_key(|(_, ((_, at), _))| *at).map(|(key, _)| key.clone())
                {
                    kept.remove(&oldest);
                }
                kept.insert((key, wire.clone()), (told, page.clone()));
            }
            answered.insert(key, page);
        }
        answered
    }

    /// What this computer shows of its own items for another's view.
    pub(super) async fn answer(&self, read: Read) -> Answer {
        let asked = read
            .body
            .as_ref()
            .and_then(|body| body.get("query"))
            .and_then(Value::as_str)
            .filter(|_| read.item == ITEM)
            .map(|wire| Query::read(&format!("?{wire}")));
        let Some(mut query) = asked.filter(|query| query.owner == "all" || store::owner_id(&query.owner)) else {
            return Answer {
                status: 400,
                value: json!({"message":"That isn't a view of the Work Queue."}),
            };
        };
        query.here_only();
        let here = self.clone();
        let read = blocking(move || {
            view::list_here(
                &here.store,
                &query,
                &here.refs,
                &Sessions::read(&here.sessions),
                here.setup.queue_setup().as_ref(),
                &here.peers.view(),
            )
        })
        .await;
        match read {
            Ok(mut value) => {
                fit(&mut value);
                Answer { status: 200, value }
            }
            Err(_) => Answer {
                status: 500,
                value: json!({"message":"The Work Queue couldn't be read."}),
            },
        }
    }
}

/// Ends the longest lists earlier until the answer's rows fit [`ANSWER_BYTES`].
fn fit(answer: &mut Value) {
    let size = |row: &Value| serde_json::to_vec(row).map_or(0, |bytes| bytes.len());
    let mut total: usize = ["items", "removed"]
        .iter()
        .flat_map(|key| store::array(answer.get(*key)))
        .map(size)
        .sum();
    if total <= ANSWER_BYTES {
        return;
    }
    // Each status's rows (and Deleted's), as listed, the last dropped first from the longest.
    let mut groups = BTreeMap::<String, Vec<usize>>::new();
    for (at, row) in store::array(answer.get("items")).iter().enumerate() {
        groups.entry(row["status"].as_str().unwrap_or_default().to_owned()).or_default().push(at);
    }
    let removed = store::array(answer.get("removed")).len();
    let mut dropped = std::collections::HashSet::new();
    let mut removed_kept = removed;
    while total > ANSWER_BYTES {
        let longest = groups.iter_mut().max_by_key(|(_, rows)| rows.len());
        match longest {
            Some((_, rows)) if rows.len() >= removed_kept && !rows.is_empty() => {
                let at = rows.pop().expect("a row");
                total -= size(&answer["items"][at]);
                dropped.insert(at);
            }
            _ if removed_kept > 0 => {
                removed_kept -= 1;
                total -= size(&answer["removed"][removed_kept]);
            }
            _ => break,
        }
    }
    if let Some(rows) = answer["items"].as_array_mut() {
        let mut at = 0;
        rows.retain(|_| {
            at += 1;
            !dropped.contains(&(at - 1))
        });
    }
    if let Some(rows) = answer["removed"].as_array_mut() {
        rows.truncate(removed_kept);
    }
}

/// A computer's answer, each row as any row told by another computer is taken.
fn page(value: &Value, now: i64) -> Option<Page> {
    let rows = |key: &str, removed: bool| -> Option<Vec<Value>> {
        Some(
            value[key]
                .as_array()?
                .iter()
                .filter_map(|row| told::summary(row, now, removed))
                .collect(),
        )
    };
    Some(Page {
        items: rows("items", false)?,
        removed: rows("removed", true)?,
        owners: store::array(value.get("owners"))
            .iter()
            .filter_map(told::owner)
            .collect(),
        labels: store::array(value.get("labels"))
            .iter()
            .filter_map(|raw| {
                labels::clean_label(
                    raw["id"].as_str()?,
                    raw["name"].as_str()?,
                    raw["color"].as_str().unwrap_or_default(),
                )
            })
            .collect(),
        totals: serde_json::from_value(value.get("counts")?.clone()).ok()?,
    })
}
