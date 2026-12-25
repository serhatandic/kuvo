//! Coalesce reads of one engine folder, including simultaneous picker opens.

use std::{collections::HashMap, sync::Arc, time::Duration};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use tokio::{
    sync::{Mutex, OwnedMutexGuard, oneshot, watch},
    time::Instant,
};

use super::Catalog;
use crate::{
    Engine,
    lifetime::{Demand, Lease},
};

const RETAIN_FOR: Duration = Duration::from_secs(10);
const PICKER_REOPEN: Duration = Duration::from_secs(2);
const MAX_FOLDERS: usize = 200;

type Lists = Option<Arc<Catalog>>;
type Reading = Shared<BoxFuture<'static, Lists>>;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    pid: u32,
    port: u16,
    directory: String,
}

#[derive(Clone)]
struct Entry {
    number: u64,
    until: Option<Instant>,
    reading: Reading,
}

#[derive(Default)]
struct Reads {
    number: u64,
    ordinary: HashMap<Key, Entry>,
    picker: HashMap<Key, Entry>,
}

impl Reads {
    fn entries(&mut self, refresh: bool) -> &mut HashMap<Key, Entry> {
        if refresh {
            &mut self.picker
        } else {
            &mut self.ordinary
        }
    }
}

#[derive(Clone)]
pub(crate) struct CatalogCache {
    reads: watch::Sender<Reads>,
    keeping: Arc<Mutex<()>>,
    /// Counts what OpenCode says of its providers and sign-ins, and its starts and ends: while it
    /// runs its own list is the one, afterwards what's kept of it.
    providers: watch::Sender<u64>,
}

impl CatalogCache {
    pub(crate) fn new() -> Self {
        Self {
            reads: watch::channel(Reads::default()).0,
            keeping: Arc::default(),
            providers: watch::channel(0).0,
        }
    }

    pub(super) fn provider_changes(&self) -> watch::Receiver<u64> {
        self.providers.subscribe()
    }

    pub(crate) fn invalidate(&self, keep_picker_open: bool) {
        self.reads.send_modify(|reads| {
            reads.ordinary.clear();
            if !keep_picker_open {
                reads.picker.clear();
            }
        });
    }

    pub(crate) fn event(&self, engine: &Engine, kind: &str, data: &serde_json::Value) {
        if kind == "models-dev.refreshed" {
            self.invalidate(false);
            // Keep the new computer-wide answer even if no picker opens before
            // this server parks. A failed passive read leaves the last good list.
            let engine = engine.clone();
            tokio::spawn(async move {
                if let Some(lease) = engine.opencode(Demand::Passive).await {
                    engine.catalogs.get(&engine, &lease, "", false).await;
                }
            });
        } else if matches!(
            kind,
            "credential.updated"
                | "credential.switched"
                | "integration.updated"
                | "model.updated"
                | "provider.updated"
                | "config.updated"
                | "plugin.updated"
                | "global.disposed"
                | "kuvo.agent.account.changed"
        ) {
            self.invalidate(kind == "model.updated" && data["pickerRefresh"] == true);
            if kind != "model.updated" {
                self.providers.send_modify(|told| *told += 1);
            }
        } else if matches!(kind, "kuvo.server.started" | crate::SERVER_EXITED) {
            self.providers.send_modify(|told| *told += 1);
        }
    }

    pub(super) async fn get(
        &self,
        engine: &Engine,
        lease: &Lease,
        directory: &str,
        refresh: bool,
    ) -> Lists {
        let key = Key {
            pid: lease.run.pid,
            port: lease.run.port,
            directory: directory.to_owned(),
        };
        let now = Instant::now();
        let mut selected = None;
        let mut start = None;
        self.reads.send_modify(|reads| {
            if let Some(entry) = reads.entries(refresh).get(&key)
                && entry.until.is_none_or(|until| now < until)
            {
                selected = Some(entry.reading.clone());
                return;
            }
            let (send, answer) = oneshot::channel::<Lists>();
            let reading = async move { answer.await.ok().flatten() }.boxed().shared();
            reads.number = reads.number.wrapping_add(1);
            let number = reads.number;
            remember(
                reads.entries(refresh),
                key.clone(),
                Entry {
                    number,
                    until: (!refresh).then_some(now + RETAIN_FOR),
                    reading: reading.clone(),
                },
            );
            selected = Some(reading);
            start = Some((send, number));
        });
        if let Some((send, number)) = start {
            let engine = engine.clone();
            let cache = self.clone();
            // A dismissed picker must leave another client following the same read.
            tokio::spawn(async move {
                let found = match load(&engine, &key, refresh).await {
                    Some((catalog, raw)) => {
                        cache.keep(&engine, &key, number, refresh, raw).await;
                        Some(Arc::new(catalog))
                    }
                    None => None,
                };
                cache.finished(key, number, refresh, found.as_deref());
                let _ = send.send(found);
            });
        }
        selected.expect("each catalog request chooses a read").await
    }

    /// An invalidated read must not overwrite the newer list on disk after a key changes.
    /// Serialize saves, checking the generation after acquiring the save slot.
    async fn keep(
        &self,
        engine: &Engine,
        key: &Key,
        number: u64,
        refresh: bool,
        raw: super::kept::Raw,
    ) {
        let keeping = self.keeping.clone().lock_owned().await;
        let current = {
            let reads = self.reads.borrow();
            let entries = if refresh { &reads.picker } else { &reads.ordinary };
            entries.get(key).is_some_and(|entry| entry.number == number)
        };
        // A folder-specific inventory is not the computer-wide offline list.
        if current && key.directory.is_empty() {
            save(engine, raw, keeping).await;
        }
    }

    /// Offline reads can derive and save a list from disk too. Serialize those saves with the
    /// live reads so a sign-in cannot be followed by an earlier offline snapshot.
    pub(crate) async fn kept(&self, engine: &Engine) -> Option<super::kept::Raw> {
        let keeping = self.keeping.clone().lock_owned().await;
        let home = engine.home.clone();
        tokio::task::spawn_blocking(move || {
            let _keeping = keeping;
            super::kept::read(&home).map(|(_, raw)| raw)
        })
            .await
            .ok()
            .flatten()
    }

    /// A mutation is an explicit request, unlike a picker read. Read and keep the server's
    /// current answer even if its delayed events invalidate the picker again meanwhile.
    pub(super) async fn refresh_after_mutation(&self, engine: &Engine, lease: Option<&Lease>) {
        let keeping = self.keeping.clone().lock_owned().await;
        self.invalidate(false);
        let found = match lease {
            Some(lease) => Catalog::read(lease, "").await,
            None => None,
        };
        // A refusal to reread the list must not make the pre-mutation snapshot authoritative
        // once the server stops. An empty default Raw is unknown, not a confirmed empty picker.
        save(engine, found.map(|(_, raw)| raw).unwrap_or_default(), keeping).await;
    }

    /// A person asked for the list anew: never one kept from a moment ago. None where OpenCode
    /// couldn't ask its providers.
    pub(super) async fn ask(&self, engine: &Engine, lease: &Lease) -> Option<Catalog> {
        let asked = crate::model_refresh::revalidate_picker(engine, lease, "").await;
        let keeping = self.keeping.clone().lock_owned().await;
        let (catalog, raw) = Catalog::read(lease, "").await?;
        self.invalidate(false);
        save(engine, raw, keeping).await;
        if !asked {
            return None;
        }
        super::kept::confirmed(&engine.home);
        Some(catalog)
    }

    fn finished(&self, key: Key, number: u64, refresh: bool, found: Option<&Catalog>) {
        let now = Instant::now();
        self.reads.send_modify(|reads| {
            let entries = reads.entries(refresh);
            let Some(entry) = entries.get_mut(&key).filter(|entry| entry.number == number) else {
                return;
            };
            if let Some(found) = found
                && (refresh || found.fallback.is_some())
            {
                if refresh {
                    entry.until = Some(now + PICKER_REOPEN);
                    let mut entry = entry.clone();
                    entry.until = Some(now + RETAIN_FOR);
                    remember(&mut reads.ordinary, key, entry);
                }
            } else {
                entries.remove(&key);
            }
        });
    }
}

async fn save(engine: &Engine, raw: super::kept::Raw, keeping: OwnedMutexGuard<()>) {
    let home = engine.home.clone();
    // A dropped request must not release the save slot while the blocking write still runs.
    let _ = tokio::task::spawn_blocking(move || {
        let _keeping = keeping;
        super::kept::keep(&home, &raw)
    }).await;
}

fn remember(entries: &mut HashMap<Key, Entry>, key: Key, entry: Entry) {
    entries.insert(key, entry);
    if entries.len() > MAX_FOLDERS
        && let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, entry)| entry.number)
            .map(|(key, _)| key.clone())
    {
        entries.remove(&oldest);
    }
}

async fn load(engine: &Engine, key: &Key, refresh: bool) -> Option<(Catalog, super::kept::Raw)> {
    let lease = engine
        .opencode(Demand::Passive)
        .await
        .filter(|lease| lease.run.pid == key.pid && lease.run.port == key.port)?;
    if refresh {
        crate::model_refresh::revalidate_picker(engine, &lease, &key.directory).await;
    }
    Catalog::read(&lease, &key.directory).await
}
