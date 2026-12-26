//! Insights' portable transcript index. The SQLite schema is the same as the old service;
//! its background readers decode only changed transcripts; summaries read the committed index.
use super::{native_index, pricing::Pricing};
use http::StatusCode;
use jiff::{Span, Timestamp, tz::TimeZone};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_protocol::{
    JsonStatus, Route, RouteSpec,
    shape::{Primitive, Shape},
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[path = "insight_lineage.rs"]
pub(super) mod lineage;
#[path = "insight_peers.rs"]
mod peers;
#[path = "insight_notes.rs"]
mod notes;
#[path = "insight_rail.rs"]
mod rail;
#[path = "insight_summary.rs"]
mod summary;

/// A model ID rendered with the same words used in usage and work views.
pub fn display_model_name(id: &str) -> String {
    summary::model_name(Some(id)).1
}
#[path = "insight_native.rs"]
mod native;
#[path = "insight_scan.rs"]
mod scan;
#[path = "insight_one_off.rs"]
mod one_off;
pub use one_off::OneOff;
use native::*;
#[path = "insight_engine.rs"]
mod engine;
#[path = "insight_routes.rs"]
mod history;
pub use history::register;
#[path = "insight_views.rs"]
mod views;
#[path = "insight_index.rs"]
mod index;
use index::Index;
#[path = "insight_keep.rs"]
mod keep;
#[path = "insight_newest.rs"]
mod newest;
#[path = "insight_slim.rs"]
mod slim;
#[path = "insight_rollup.rs"]
mod rollup;
#[path = "insight_projects.rs"]
mod projects;
pub(crate) use views::register_views;
use views::*;
#[cfg(test)]
#[path = "insights_tests.rs"]
mod tests;

const DAY: i64 = 86_400_000;
const SQL:&str="
CREATE TABLE IF NOT EXISTS state (key TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS event (
 key TEXT PRIMARY KEY, seq INTEGER, sender TEXT, received INTEGER NOT NULL,
 at INTEGER NOT NULL, session TEXT NOT NULL, computer TEXT NOT NULL, bot TEXT, bot_name TEXT, title TEXT,
 provider TEXT NOT NULL, account TEXT, model TEXT, agent TEXT, human INTEGER NOT NULL, partial INTEGER NOT NULL,
 cost REAL, tokens INTEGER, input INTEGER, cache_read INTEGER, cache_write INTEGER, output INTEGER,
 skills TEXT NOT NULL, body TEXT NOT NULL, supersedes TEXT, processed INTEGER
);
CREATE INDEX IF NOT EXISTS event_time ON event(at, session);
CREATE INDEX IF NOT EXISTS event_session ON event(session, at);
CREATE INDEX IF NOT EXISTS event_computer ON event(computer, at, session);
CREATE INDEX IF NOT EXISTS event_bot ON event(bot, at, session);
CREATE INDEX IF NOT EXISTS event_provider ON event(provider, at, session);
CREATE INDEX IF NOT EXISTS event_account ON event(account, at, session);
CREATE INDEX IF NOT EXISTS event_seq ON event(seq);
CREATE INDEX IF NOT EXISTS event_supersedes ON event(supersedes) WHERE supersedes IS NOT NULL;";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
/// The index's schema steps; its format version is how many there are.
const STEPS: [fn(&Connection) -> rusqlite::Result<()>; 1] = [|db| db.execute_batch(SQL)];
/// COMPAT(2027-03-11): The index from before #5574, its records' bodies whole: an older box reads it. This one moves
/// it to `INDEX` once (`keep`), and doesn't write it again.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub(crate) const OLDER_INDEX: &str = "insights.sqlite";
/// The index, its records' bodies kept without what their columns hold (#5574, `slim`): a new
/// path, so going back a version finds the older one as it was.
pub(crate) const INDEX: &str = "insights-2.sqlite";
/// The index Insights reads and writes: `INDEX`, or the older one until it's moved.
pub(crate) fn index_path(home: &Path) -> PathBuf {
    let folder = home.join("agents/usage");
    let index = folder.join(INDEX);
    let older = folder.join(OLDER_INDEX);
    if index.exists() || !older.exists() {
        index
    } else {
        older
    }
}
/// Whether this index keeps bodies slim: only `INDEX`, never the older one an older box reads.
fn slims(db: &Connection) -> bool {
    db.path()
        .and_then(|path| Path::new(path).file_name()?.to_str().map(|name| name == INDEX))
        .unwrap_or(false)
}
/// The body to store for a record written as `text`, with `mirror` its columns.
fn stored(db: &Connection, text: &str, mirror: &slim::Mirror) -> String {
    if slims(db) {
        slim::slim(text, mirror)
    } else {
        text.to_owned()
    }
}
/// A record's stored body and the columns it's rebuilt from (`slim`), for `body_of`; `alias` is
/// the event table's name in the query.
fn body_columns(alias: &str) -> String {
    std::iter::once("body")
        .chain(slim::MIRRORED.split(','))
        .map(|column| format!("{alias}.{column}"))
        .collect::<Vec<_>>()
        .join(",")
}
/// A record's body as it was written, from `body_columns` at `start`.
fn body_of(row: &rusqlite::Row<'_>, start: usize) -> rusqlite::Result<String> {
    let body: String = row.get(start)?;
    Ok(slim::full(&body, &slim::Mirror::read(row, start + 1)?))
}
fn hash(value: &Value) -> String {
    hex::encode(Sha256::digest(serde_json::to_vec(value).expect("metadata")))
}
fn get(db: &Connection, key: &str) -> Result<Option<Value>> {
    let body: Option<String> = db
        .query_row("SELECT body FROM state WHERE key=?", [key], |r| r.get(0))
        .optional()?;
    Ok(body.map(|b| serde_json::from_str(&b)).transpose()?)
}
fn set(db: &Connection, key: &str, value: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO state VALUES (?,?) ON CONFLICT(key) DO UPDATE SET body=excluded.body WHERE state.body IS NOT excluded.body",
        params![key, serde_json::to_string(value)?],
    )?;
    Ok(())
}
type FileStamp = Option<(u64, Option<u128>)>;
fn file_stamp(path: &std::path::Path) -> FileStamp {
    std::fs::metadata(path).ok().map(|m| {
        (
            m.len(),
            m.modified()
                .ok()
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos()),
        )
    })
}
struct PriceBook {
    stamp: [FileStamp; 3],
    catalog: Arc<Pricing>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct TranscriptRevision {
    generation: String,
    revision: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct TranscriptCheckpoint {
    stamp: String,
    header: String,
    cursor: Option<TranscriptRevision>,
    decoded: u64,
    /// The conversation's title and its bot's name in `header`: with only these changed, no
    /// record is read again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, rename = "botName", skip_serializing_if = "Option::is_none")]
    bot_name: Option<String>,
}
#[derive(Clone)]
pub struct Service {
    home: PathBuf,
    name: String,
    key: String,
    alias: Arc<std::sync::OnceLock<String>>,
    hostname: String,
    machine_identity: Arc<std::sync::OnceLock<String>>,
    gate: Arc<Mutex<()>>,
    index: index::Idle,
    caught_up: Arc<std::sync::atomic::AtomicBool>,
    // A read-only scan confirms freshness without making the durable index dirty.
    local_counted: Arc<std::sync::atomic::AtomicI64>,
    // No-op file observations not written yet, tied to the durable checkpoint they extend.
    observed_stamps: Arc<Mutex<BTreeMap<String, (TranscriptCheckpoint, TranscriptCheckpoint)>>>,
    // The transcripts to look at once more, with their stamp and when it was first seen
    // (`Service::settled`), and word that one was added.
    unsettled: Arc<Mutex<BTreeMap<String, (String, i64)>>>,
    look_again: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    transcripts_opened: Arc<std::sync::atomic::AtomicUsize>,
    // How much of the usage kept was priced again.
    #[cfg(test)]
    priced_again: Arc<std::sync::atomic::AtomicUsize>,
    // A maker can stream words without new usage. Observe its cursor in memory
    // until a fold that writes anyway, or looks at everything, writes it too.
    native_observations: Arc<Mutex<native_index::Observations>>,
    engine_observations:
        Arc<Mutex<BTreeMap<String, (Option<Value>, super::engine_index::Checkpoint)>>>,
    account_scans: Arc<Mutex<BTreeMap<(String, String), i64>>>,
    peer_observations: Arc<Mutex<BTreeMap<String, (Value, Value)>>>,
    // When all of a computer's usage was last here, by this one's clock.
    peer_whole: Arc<Mutex<BTreeMap<String, i64>>>,
    // The computers whose time in there is still to be read from the index, and forgotten in it.
    whole_due: Arc<Mutex<(BTreeSet<String>, BTreeSet<String>)>>,
    // When somebody last looked at usage here, which is when others are asked for theirs.
    looks: tokio::sync::watch::Sender<Looks>,
    // Since when a computer's usage is awaited by who looks, and whether it was asked since. Gone
    // once all of it came.
    awaited: Arc<Mutex<BTreeMap<String, (i64, bool)>>>,
    // When this computer last started, connected or lost its connection: which others are there and
    // what they have isn't known at once.
    reach_from: Arc<std::sync::atomic::AtomicI64>,
    prices: Arc<Mutex<Option<PriceBook>>>,
    history: Option<HistoryContext>,
    directory: Option<kuvo_peers::setup_lists::Reader>,
    native_ready: Arc<std::sync::atomic::AtomicBool>,
    engine_ready: Arc<std::sync::atomic::AtomicBool>,
    issues: Arc<Mutex<BTreeSet<String>>>,
    scope: Arc<Mutex<super::insight_mail::Scope>>,
    history_peers: Arc<Mutex<super::history_peers::Book>>,
    history_file: Arc<kuvo_store::kept_file::KeptFile>,
    index_changes: tokio::sync::watch::Sender<u64>,
    manual_refresh: tokio::sync::broadcast::Sender<()>,
    rail_update: Arc<tokio::sync::Notify>,
    summary_revision: Arc<std::sync::atomic::AtomicU64>,
    summary_cache: Arc<Mutex<BTreeMap<String, summary::Kept>>>,
    kept_summary: Arc<Mutex<Option<summary::KeptSummaries>>>,
    summary_refreshing: Arc<Mutex<BTreeSet<String>>>,
    summary_persist: Arc<Mutex<()>>,
    cursor_reader: Option<super::standalone::Readers>,
    cursor_busy: Arc<tokio::sync::Mutex<()>>,
}
/// When somebody last looked (ms): at what was used, and at the accounts' hours (`kuvo/usage`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Looks {
    pub insights: i64,
    pub history: i64,
}
#[derive(Clone)]
struct HistoryContext {
    settings: super::settings::Service,
    limits: super::limits::Service,
}
impl Service {
    pub fn new(home: PathBuf, name: String, key: String, hostname: &str) -> Self {
        let history_file = kuvo_store::kept_file::KeptFile::new(home.join("agents/usage/peers.json"));
        let peer_history = super::history_peers::Book::read(history_file.path());
        Self {
            home,
            name,
            key,
            hostname: hostname.to_owned(),
            machine_identity: Arc::default(),
            alias: Arc::default(),
            gate: Arc::default(),
            index: Arc::default(),
            caught_up: Arc::default(),
            local_counted: Arc::default(),
            observed_stamps: Arc::default(),
            unsettled: Arc::default(),
            look_again: Arc::default(),
            #[cfg(test)]
            transcripts_opened: Arc::default(),
            #[cfg(test)]
            priced_again: Arc::default(),
            native_observations: Arc::default(),
            engine_observations: Arc::default(),
            account_scans: Arc::default(),
            peer_observations: Arc::default(),
            peer_whole: Arc::default(),
            whole_due: Arc::default(),
            looks: tokio::sync::watch::channel(Looks::default()).0,
            awaited: Arc::default(),
            reach_from: Arc::default(),
            prices: Arc::default(),
            history: None,
            directory: None,
            native_ready: Arc::default(),
            engine_ready: Arc::default(),
            issues: Arc::default(),
            scope: Arc::default(),
            history_peers: Arc::new(Mutex::new(peer_history)),
            history_file: Arc::new(history_file),
            index_changes: tokio::sync::watch::channel(0).0,
            manual_refresh: tokio::sync::broadcast::channel(4).0,
            rail_update: Arc::default(),
            summary_revision: Arc::default(),
            summary_cache: Arc::default(),
            kept_summary: Arc::default(),
            summary_refreshing: Arc::default(),
            summary_persist: Arc::default(),
            cursor_reader: None,
            cursor_busy: Arc::default(),
        }
    }
    /// The Insights gate, held while the index is read or written.
    fn hold(&self) -> std::sync::MutexGuard<'_, ()> {
        self.gate.lock().expect("insights gate")
    }
    pub fn with_directory(mut self, directory: kuvo_peers::setup_lists::Reader) -> Self {
        self.directory = Some(directory);
        self
    }
    fn conversation_destination(&self, session: &str) -> Value {
        let key = self.directory.as_ref().and_then(|directory| {
            let view = directory.view();
            let owner = view.owner_of(
                kuvo_peers::directory::RecordScope::Session,
                session,
                directory.now(),
            )?;
            let key = owner.key?;
            (owner.local || view.roster.member(&key).is_some())
                .then(|| kuvo_wire::keys::encode(&key))
        });
        key.map_or_else(
            || json!({"status":"unavailable"}),
            |computer| json!({"status":"available","computer":computer}),
        )
    }
    fn peer_bots(&self) -> Vec<(String, kuvo_peers::directory::AnnouncedAgent)> {
        use kuvo_peers::directory::AgentKind;
        let Some(directory) = &self.directory else {
            return vec![];
        };
        let view = directory.view();
        view.roster
            .members
            .iter()
            .flat_map(|member| {
                let key = kuvo_wire::keys::encode(&member.key);
                view.told_agents(&member.key)
                    .into_iter()
                    .filter(|a| a.kind == AgentKind::Bot)
                    .map(move |bot| (key.clone(), bot))
            })
            .collect()
    }
    fn bot_homes(&self) -> BTreeMap<String, String> {
        let mut homes = self
            .peer_bots()
            .into_iter()
            .map(|(key, bot)| (bot.session, key))
            .collect::<BTreeMap<_, _>>();
        if let Some(directory) = &self.directory
            && let Some(bots) = directory.view().local.bots.as_ref()
        {
            for bot in bots.values() {
                homes.insert(bot.session.clone(), self.own_key().to_owned());
            }
        }
        homes
    }
    pub fn with_history(
        mut self,
        settings: super::settings::Service,
        limits: super::limits::Service,
    ) -> Self {
        self.history = Some(HistoryContext { settings, limits });
        self
    }
    pub fn with_cursor(mut self, reader: Option<super::standalone::Readers>) -> Self {
        self.cursor_reader = reader.filter(super::standalone::Readers::cursor_history_available);
        self
    }
    pub async fn refresh_usage(&self) {
        self.recount().await;
        self.refresh_cursor().await;
    }
    pub(super) fn cursor_held(&self, account: &super::limits::Account, at: u64) -> bool {
        self.history
            .as_ref()
            .is_some_and(|history| history.limits.held_cursor(account, at))
    }
    pub async fn refresh_cursor(&self) {
        let Some(reader) = self.cursor_reader.as_ref() else {
            return;
        };
        let Ok(_busy) = self.cursor_busy.try_lock() else {
            return;
        };
        reader.refresh_cursor_history(self).await;
    }
    pub fn follow_cursor(
        &self,
        mut clients: tokio::sync::watch::Receiver<usize>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        self.cursor_reader.as_ref()?;
        let service = self.clone();
        Some(tokio::spawn(async move {
            service.refresh_cursor().await;
            loop {
                if clients.wait_for(|n| *n > 0).await.is_err() {
                    break;
                }
                let mut delay = timer_fires::interval(
                    Timer::UsageInsightsRefresh,
                    std::time::Duration::from_secs(300),
                );
                delay.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        change=clients.changed()=>{
                            if change.is_err(){return;}
                            if *clients.borrow()==0{break;}
                        },
                        _=delay.tick()=>{if *clients.borrow()==0{break;}service.refresh_cursor().await;}
                    }
                }
            }
        }))
    }
    pub fn fallback(&self) -> (Option<String>, bool) {
        self.history
            .as_ref()
            .map(|history| history.settings.codex_fallback())
            .unwrap_or_default()
    }
    fn ready(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        self.caught_up.load(Acquire)
            && self.native_ready.load(Acquire)
            && self.engine_ready.load(Acquire)
    }
    fn counted(&self, db: &Connection) -> Result<Option<i64>> {
        let local = self
            .local_counted
            .load(std::sync::atomic::Ordering::Acquire);
        if local != 0 {
            return Ok(Some(local));
        }
        Ok(get(db, "rust-local-scan")?.and_then(|v| v.as_i64()))
    }
    fn remember_counted(&self, now: i64) {
        self.local_counted
            .store(now, std::sync::atomic::Ordering::Release);
    }
    fn remember_account_scan(&self, provider: &str, source: String, now: i64) {
        self.account_scans
            .lock()
            .expect("usage account scans")
            .insert((provider.into(), source), now);
    }
    /// The prices of now, with all the usage kept here priced by them. Called with the Insights
    /// gate held: whoever writes usage takes its prices under the same hold, never from before.
    fn price_index(
        &self,
        db: &mut Connection,
        now: i64,
    ) -> Result<(Arc<Pricing>, Option<String>, bool)> {
        let pricing = self.pricing()?;
        let (fallback, chosen) = self.fallback();
        let stamp = self
            .prices
            .lock()
            .expect("price book")
            .as_ref()
            .map(|book| book.stamp)
            .unwrap_or_default();
        // Which lists were last held against the usage. A new one is only a reason to look.
        let lists = format!(
            "{PRICED_BY_MODEL}{}",
            hash(&json!([stamp, fallback, super::pricing::shipped()]))
        );
        let before = [
            get(db, "native-price-v1")?,
            get(db, "rust-insight-price-v1")?,
        ];
        let before = before.each_ref().map(|kept| kept.as_ref().and_then(Value::as_str));
        if before == [Some(lists.as_str()); 2] {
            return Ok((pricing, fallback, chosen));
        }
        let by_model = before.iter().all(|kept| kept.is_some_and(|k| k.starts_with(PRICED_BY_MODEL)));
        let tx = db.transaction()?;
        if !by_model {
            super::repricing::forget(&tx)?;
        }
        // COMPAT(2027-03-23): A release before prices were kept by model priced everything by the
        // lists it names here. If they're still today's, that's kept as it is, not done again.
        // (Not without all three: its own lists stood in for one missing, and ours may be newer.)
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let catalog = hash(&json!(["usage-pricing-v1", stamp]));
        let epoch = hash(&json!([catalog, fallback]));
        let again = if before == [Some(epoch.as_str()), Some(catalog.as_str())]
            && stamp.iter().all(Option::is_some)
        {
            super::history::priced(&tx, &pricing, fallback.as_deref())?;
            priced_events(&tx, &pricing)?;
            0
        } else {
            super::history::reprice(&tx, &pricing, fallback.as_deref(), now)?
                + reprice_events(&tx, &pricing, now)?
        };
        for key in ["native-price-v1", "rust-insight-price-v1"] {
            set(&tx, key, &json!(lists))?;
        }
        tx.commit()?;
        #[cfg(test)]
        self.priced_again.fetch_add(again, std::sync::atomic::Ordering::Relaxed);
        if again > 0 {
            self.changed_index();
        }
        Ok((pricing, fallback, chosen))
    }
    fn machine_identity(&self) -> &str {
        self.machine_identity
            .get_or_init(|| kuvo_os::usage_computer::identity(&self.hostname))
    }
    fn alias(&self) -> &str {
        self.alias.get_or_init(|| {
            kuvo_store::files::text_of(&self.home.join("backup/restore.json"))
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| {
                    v["insightsAlias"]
                        .as_str()
                        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    hash(&json!(["kuvo insight computer", self.machine_identity()]))[..32]
                        .to_owned()
                })
        })
    }
    fn own_key(&self) -> &str {
        if self.key.is_empty() {
            self.alias()
        } else {
            &self.key
        }
    }
    /// The index, on the connection of the use before where it's still that file.
    fn open(&self) -> Result<Index> {
        let path = index_path(&self.home);
        let db = Index::take(&self.index, &path, || self.open_anew())?;
        // What's read into the index is written with how far it was read: what a power cut takes of
        // the last seconds is read again. So a change doesn't wait for the disk; what's only here
        // does (`count_one_off`).
        db.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(db)
    }
    fn open_anew(&self) -> Result<Connection> {
        let folder = self.home.join("agents/usage");
        kuvo_store::files::create_private_dirs(&folder)?;
        let path = index_path(&self.home);
        if std::fs::metadata(&path).map_or(true, |file| file.len() == 0) {
            // A new index hands its free pages back a few at a time from the start, so it never
            // needs a full rebuild to shrink (#5499). (Only an empty file takes the setting; one
            // left empty by a crash here still does.)
            Connection::open(&path)?
                .execute_batch("PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL;")?;
        }
        let mut db = kuvo_store::sqlite::open_wal(
            &path,
            kuvo_store::sqlite::INSIGHTS_BUSY,
            "Insights database",
            &STEPS,
        )?;
        // Keep the additive tables, indexes and triggers together. A failed
        // open must leave the last complete schema for the next attempt.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        native_index::schema(&tx)?;
        super::history::schema(&tx)?;
        super::repricing::schema(&tx, &[super::repricing::EVENTS])?;
        lineage::schema(&tx)?;
        rollup::schema(&tx)?;
        projects::schema(&tx)?;
        tx.commit()?;
        Ok(db)
    }
    /// `db` again if the index it's on has moved since it was opened (`keep`, #5574). Called with
    /// the Insights gate held.
    fn current(&self, db: &mut Index) -> Result<()> {
        if !db.is_at(&index_path(&self.home)) {
            *db = self.open()?;
        }
        Ok(())
    }
    fn pricing(&self) -> Result<Arc<Pricing>> {
        let folder = self.home.join("agents/usage/pricing");
        let stamp = ["litellm.json", "models_dev.json", "supplement.json"]
            .map(|name| file_stamp(&folder.join(name)));
        let mut book = self.prices.lock().expect("usage price book");
        if let Some(kept) = book.as_ref().filter(|kept| kept.stamp == stamp) {
            return Ok(kept.catalog.clone());
        }
        let catalog = Arc::new(Pricing::load(Some(&folder))?);
        *book = Some(PriceBook {
            stamp,
            catalog: catalog.clone(),
        });
        Ok(catalog)
    }

    fn history_view(&self, params: BTreeMap<String, String>) -> Result<Value> {
        let now = kuvo_store::now_ms();
        self.looks.send_modify(|looks| looks.history = now);
        let zone = params
            .get("zone")
            .and_then(|zone| TimeZone::get(zone).ok())
            .unwrap_or_else(TimeZone::system);
        let _gate = self.hold();
        let mut db = self.open()?;
        let (pricing, fallback, chosen) = self.price_index(&mut db, now)?;
        let accounts = self.local_accounts(&db, now)?;
        let computer = super::history::Computer {
            key: self.own_key().into(),
            name: self.name.clone(),
            here: true,
            away: false,
            accounts,
        };
        let mut computers = vec![computer];
        computers.extend(self.peer_history(now));
        drop(_gate);
        super::history::view(computers, now, zone, &pricing, fallback.as_deref(), chosen)
    }
    pub fn follow_prices(&self, personal: &std::path::Path) -> Option<tokio::task::JoinHandle<()>> {
        let mut feeds = super::price_feed::Feeds::for_home(&self.home, personal)?;
        let service = self.clone();
        Some(tokio::spawn(async move {
            loop {
                let now = super::limits::now();
                if feeds.refresh_due(now).await {
                    let service = service.clone();
                    let result =
                        tokio::task::spawn_blocking(move || -> std::result::Result<(), String> {
                            let _gate = service.hold();
                            let mut db = service.open().map_err(|e| e.to_string())?;
                            service
                                .price_index(&mut db, kuvo_store::now_ms())
                                .map_err(|e| e.to_string())?;
                            Ok(())
                        })
                        .await;
                    if !matches!(result, Ok(Ok(()))) {
                        eprintln!("Couldn't update usage prices: {result:?}");
                    }
                }
                timer_fires::sleep(
                    Timer::UsagePriceFeed,
                    std::time::Duration::from_millis(
                        feeds.next().saturating_sub(super::limits::now()).max(1000),
                    ),
                )
                .await;
            }
        }))
    }
    pub fn follow(&self, hub: kuvo_os::watch::WatchHub) -> tokio::task::JoinHandle<()> {
        use kuvo_os::watch::Options;
        let service = self.clone();
        tokio::spawn(async move {
            // Subscribe before the initial catch-up: writes concurrent with it are not lost.
            let root = service.home.join("agents/sessions");
            let mut watch = match hub
                .subscribe(
                    root,
                    Options {
                        recursive: true,
                        create: true,
                    },
                )
                .await
            {
                Ok(watch) => watch,
                Err(error) => {
                    eprintln!("Couldn't follow Insights transcripts: {error}");
                    return;
                }
            };
            // (Taken from the watch as they come: left waiting in it while a scan runs, they
            // overflowed it, and an overflow means looking at everything again, which took
            // longer still, #5165.)
            let (notices, taken) = tokio::sync::mpsc::unbounded_channel();
            let mut forward = tokio::task::JoinSet::new();
            forward.spawn(service.clone().follow_rail());
            forward.spawn(async move {
                while let Some(notice) = watch.recv().await {
                    if notices.send(notice).is_err() {
                        break;
                    }
                }
            });
            // (The forwarding ends with this task, aborted or not: the set aborts it on drop.)
            service.fold_notices(taken).await;
        })
    }

    /// The conversations' changes, as the folder watch tells them, folded into the index.
    pub(super) async fn fold_notices(
        self,
        mut notices: tokio::sync::mpsc::UnboundedReceiver<kuvo_os::watch::Notice>,
    ) {
        let service = self;
        {
            // What's come in since the last scan. Notices keep being taken while a scan runs:
            // left waiting they overflow the watch's buffer, and an overflow means looking at
            // everything again, which took longer still (#5165).
            let mut pending = Batch::default();
            let mut open = true;
            while open {
                if pending.is_empty() {
                    let settles = service.settles_in(kuvo_store::now_ms());
                    tokio::select! {
                        notice = notices.recv() => match notice {
                            Some(notice) => pending.add(notice),
                            None => break,
                        },
                        () = service.look_again.notified() => continue,
                        () = timer_fires::sleep(Timer::UsageInsightsSettle, settles.unwrap_or_default()), if settles.is_some() => {}
                    }
                }
                // File writes arrive in bursts (SQLite WALs and metadata). Batch a burst,
                // not a timed full-history walk. Access-only events never reach this watcher.
                let until = tokio::time::Instant::now() + std::time::Duration::from_millis(250);
                while let Ok(notice) = tokio::time::timeout_at(until, notices.recv()).await {
                    match notice {
                        Some(notice) => pending.add(notice),
                        None => {
                            open = false;
                            break;
                        }
                    }
                }
                let again = service.settling(kuvo_store::now_ms());
                pending.changed.extend(again.keys().cloned());
                if pending.is_empty() {
                    continue;
                }
                let Batch { changed, rescan } = std::mem::take(&mut pending);
                let worker = service.clone();
                let scan = tokio::task::spawn_blocking(move || {
                    let service = worker;
                    let _gate = service.hold();
                    let mut db = service.open().map_err(|e| e.to_string())?;
                    let now = kuvo_store::now_ms();
                    let selected = (!rescan).then_some(&changed);
                    // (Only the first look at everything writes every conversation's line into
                    // its events again: a line and its events change together after that.)
                    let catching_up =
                        rescan && !service.caught_up.load(std::sync::atomic::Ordering::Acquire);
                    let index_changed = service
                        .scan_changed(&mut db, now, selected, catching_up)
                        .map_err(|e| e.to_string())?;
                    if rescan {
                        service
                            .caught_up
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                    // (Only what changed it is news: a transcript just read isn't, nor a look
                    // at everything that found nothing new.)
                    if catching_up || index_changed {
                        service.changed_index();
                    }
                    Ok::<_, String>(())
                });
                tokio::pin!(scan);
                let result = loop {
                    tokio::select! {
                        result = &mut scan => break result,
                        notice = notices.recv(), if open => match notice {
                            Some(notice) => pending.add(notice),
                            None => open = false,
                        },
                    }
                };
                service.looked_again(&again);
                if !matches!(result, Ok(Ok(()))) {
                    eprintln!("Couldn't fold Insights updates: {result:?}");
                }
            }
        }
    }
}
/// The conversations whose files changed, or whether everything is to be looked at again.
#[derive(Default)]
struct Batch {
    changed: BTreeSet<String>,
    rescan: bool,
}

impl Batch {
    fn add(&mut self, notice: kuvo_os::watch::Notice) {
        use kuvo_os::watch::Notice;
        match notice {
            Notice::Changed { paths } => {
                for path in &paths {
                    if let Some(id) = path.iter().next().and_then(|part| part.to_str()) {
                        self.changed.insert(id.to_owned());
                    }
                }
            }
            Notice::Rescan => self.rescan = true,
            Notice::Failed(error) => {
                eprintln!("Insights file watch: {error}");
                self.rescan = true;
            }
        }
    }

    fn is_empty(&self) -> bool {
        !self.rescan && self.changed.is_empty()
    }
}

/// Keep the wire-compatible compact record and its SQL projection together.
#[allow(clippy::too_many_arguments)]
fn save_event(
    db: &Connection,
    seq: &mut u64,
    now: i64,
    body: Value,
    cost: Option<f64>,
    count: Option<u64>,
    processed: Option<u64>,
    input: Option<u64>,
    cached: Option<u64>,
    creation: Option<u64>,
    output: Option<u64>,
) -> Result<()> {
    let field = |name: &str| body[name].as_str();
    let key = field("key").ok_or("missing usage event key")?;
    // (Folded into a rollup, it stays there, #5599.)
    if rollup::folded(db, key, field("supersedes"))? {
        return Ok(());
    }
    let encoded = serde_json::to_string(&body)?;
    // Explicit absence belongs in the record; incomplete buckets belong in
    // the indexed aggregate flag. The wire retains the known/null buckets.
    let partial = body["human"] != true
        && (body["partial"] == true
            || [
                "input",
                "output",
                "cacheRead",
                "cacheWrite5m",
                "cacheWrite1h",
            ]
            .iter()
            .any(|field| body["tokens"][*field].as_u64().is_none()));
    let previous: Option<(String, Option<String>, Option<u64>)> = db
        .prepare_cached(&format!(
            "SELECT sender,seq,{} FROM event WHERE key=?",
            body_columns("event")
        ))?
        .query_row([key], |r| Ok((body_of(r, 2)?, r.get(0)?, r.get(1)?)))
        .optional()?;
    if previous
        .as_ref()
        .is_some_and(|(before, sender, seq)| {
            sender.is_none()
                && seq.is_some()
                && (before == &encoded || newest::same_but_names(before, &body))
        })
    {
        return Ok(());
    }
    let next = *seq + 1;
    let stored = stored(db, &encoded, &slim::Mirror::of(&body));
    let changed = db.prepare_cached("INSERT INTO event VALUES (?1,?2,NULL,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)
        ON CONFLICT(key) DO UPDATE SET seq=excluded.seq,sender=NULL,received=MIN(event.received,excluded.received),at=excluded.at,session=excluded.session,computer=excluded.computer,bot=excluded.bot,bot_name=excluded.bot_name,title=excluded.title,provider=excluded.provider,account=excluded.account,model=excluded.model,agent=excluded.agent,human=excluded.human,partial=excluded.partial,cost=excluded.cost,tokens=excluded.tokens,input=excluded.input,cache_read=excluded.cache_read,cache_write=excluded.cache_write,output=excluded.output,skills=excluded.skills,body=excluded.body,supersedes=excluded.supersedes,processed=excluded.processed
        WHERE (event.computer=excluded.computer OR (json_extract(excluded.body,'$.attributed')=1 AND COALESCE(json_extract(event.body,'$.attributed'),0)=0)) AND (event.partial=1 OR excluded.partial=0)")?.execute(
        params![key,next,now,body["at"].as_i64(),field("session"),field("computer"),field("bot"),field("botName"),field("title"),field("provider"),field("account"),field("model"),field("agent"),body["human"].as_bool().unwrap_or(false),partial,cost,count,input,cached,creation,output,serde_json::to_string(body.get("skills").unwrap_or(&json!([])))?,stored,field("supersedes"),processed])?;
    if changed != 0 {
        *seq = next;
    }
    Ok(())
}
/// Starts the name of the lists that usage was priced by, model by model (`repricing`). An older
/// release takes it for lists it doesn't know, and prices everything once. Changing how a price is
/// worked out, not the lists, needs another name here: then this release does too.
const PRICED_BY_MODEL: &str = "models/";
/// The records asking for something the lists now have another price for.
fn priced_events(db: &Connection, pricing: &Pricing) -> Result<Vec<String>> {
    super::repricing::changed(db, &super::repricing::EVENTS, |asks| {
        // (`1` or `0`, then the models `estimate_body` tries.)
        let (codex, models) = asks.split_at(1);
        let models: Vec<Option<String>> = serde_json::from_str(models).unwrap_or_default();
        models
            .iter()
            .flatten()
            .map(|model| {
                if codex == "1" {
                    super::codex_pricing::prices(pricing, model, None)
                } else {
                    json!(pricing.resolve(model))
                }
            })
            .collect()
    })
}
/// Prices those again. How many that was.
fn reprice_events(db: &Connection, pricing: &Pricing, now: i64) -> Result<usize> {
    let mut again = 0;
    let part = super::repricing::EVENTS;
    let mut query = db.prepare(&format!(
        "SELECT key,{} FROM event INDEXED BY event_asks WHERE {} AND {}=?",
        body_columns("event"),
        part.priced,
        part.asks
    ))?;
    for asked in priced_events(db, pricing)? {
        let mut rows = query.query([asked])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let body = body_of(row, 1)?;
            let cost = estimate_body(&serde_json::from_str(&body)?, pricing, now);
            db.execute(
                "UPDATE event SET cost=? WHERE key=? AND cost IS NOT ?",
                params![cost, key, cost],
            )?;
            again += 1;
        }
    }
    Ok(again)
}
fn estimate_body(body: &Value, pricing: &Pricing, now: i64) -> Option<f64> {
    if body["human"] == true || body["partial"] == true {
        return None;
    }
    let t = &body["tokens"];
    let counts = super::native_logs::Counts {
        input: t["input"].as_u64()?,
        output: t["output"].as_u64()?,
        cache_read: t["cacheRead"].as_u64()?,
        cache_write_5m: t["cacheWrite5m"].as_u64()?,
        cache_write_1h: t["cacheWrite1h"].as_u64()?,
        fast: t["fast"] == true,
        ultrafast: t["ultrafast"] == true,
        ..Default::default()
    };
    let model = body["model"].as_str()?;
    let models = body["pricingModels"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_else(|| vec![model]);
    if body["provider"] == "codex" {
        return models
            .into_iter()
            .find_map(|m| super::codex_pricing::price(pricing, m, now, &counts, None).cost);
    }
    models.into_iter().find_map(|m| {
        pricing
            .resolve(m)
            .map(|rates| rates.cost(&counts.price_tokens(), body["provider"] != "cursor"))
    })
}
pub(super) fn provider_name(provider: &str) -> &str {
    match provider.split('@').next().unwrap_or(provider) {
        "claude-code" => "claude",
        "codex-cli" => "codex",
        "grok-cli" => "grok",
        other => other,
    }
}
fn token_count(raw: &Value) -> Option<u64> {
    super::engine_readers::number(raw)
        .filter(|n| *n >= 0. && *n <= 9_007_199_254_740_991. && n.fract() == 0.)
        .map(|n| n as u64)
}
fn tokens(raw: &Value) -> Option<super::insight_mail::Buckets> {
    if !raw.is_object() {
        return None;
    }
    // The reference exposes unknown buckets as null. Known counts still
    // contribute to totals; a partial observation never estimates spend.
    let count = token_count;
    Some(super::insight_mail::Buckets {
        input: count(&raw["input"]),
        output: count(&raw["output"])
            .map(|n| n.saturating_add(count(&raw["reasoning"]).unwrap_or(0))),
        cache_read: count(&raw["cache"]["read"]),
        cache_write_5m: count(&raw["cache"]["write"]),
        cache_write_1h: Some(0),
        fast: false,
        ultrafast: false,
    })
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
struct Sums {
    cost: f64,
    tokens: u64,
    cached: u64,
    input: u64,
    /// Calls with no price known.
    #[serde(default)]
    unpriced: u64,
    /// Calls whose agent doesn't say all their tokens.
    #[serde(default)]
    partial: u64,
}
impl Sums {
    fn add(&mut self, other: &Self) {
        self.cost += other.cost;
        self.tokens = self.tokens.saturating_add(other.tokens);
        self.cached = self.cached.saturating_add(other.cached);
        self.input = self.input.saturating_add(other.input);
        self.unpriced += other.unpriced;
        self.partial += other.partial;
    }
    fn rate(&self) -> Option<f64> {
        (self.input != 0).then(|| (self.cached as f64 / self.input as f64).min(1.0))
    }
    fn measures(&self) -> Value {
        let mut row = json!({"cost":(self.cost*1e6).round()/1e6,"tokens":self.tokens,"cacheRate":self.rate()});
        for (field, calls) in [("unpriced", self.unpriced), ("partial", self.partial)] {
            if calls > 0 {
                row[field] = json!(calls);
            }
        }
        row
    }
}
fn time_bounds(now: i64, zone: &TimeZone, period: i32) -> Result<Vec<(String, i64)>> {
    let today = Timestamp::from_millisecond(now)?
        .to_zoned(zone.clone())
        .date();
    let mut days = vec![];
    for days_ago in (0..period).rev() {
        let date = today.checked_sub(Span::new().days(days_ago))?;
        let start = date
            .at(0, 0, 0, 0)
            .to_zoned(zone.clone())?
            .timestamp()
            .as_millisecond();
        days.push((date.to_string(), start));
    }
    Ok(days)
}
