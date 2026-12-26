//! Insights keeps what its views read, and no more (#5499). The longest any view or route
//! looks back is a year (the 365-day period, in any time zone), and the readers already
//! ignore anything older than `KEEP`. The coding agents' own calls are read by the usage history
//! (35 days) and, for Kuvo's turns, into their records: they're kept `KEEP_CALLS`, and a turn begun
//! before the calls let go is settled, its records kept as they were read (#5574). What has aged
//! past these is let go a little at a time, records written before #5574 are slimmed (`slim`), and
//! the space it frees is handed back once that's worth it.
//!
//! None of it waits for the computer to be quiet: one at work all day, or in touch with another
//! computer, never is. A batch holds Insights for milliseconds. The two steps that go through the
//! whole file (`Step::Rebuild`), once each, hold it longer: what's asked or counted meanwhile
//! waits for the gate, and is answered from, or written to, the file that's there after.
//!
//! Records older than 40 days are folded into quarter-hour rollups (`rollup`, #5599), which every
//! view reads as it read the records, once this release is confirmed (a release it could go back to
//! reads only records). Each batch is one transaction, so a crash leaves the index as it was before
//! the batch or after it, and the next pass carries on.
use super::*;
use std::time::Duration;

/// What's older than these no view or route reads, and no reader takes in again.
pub(super) const KEEP: i64 = native_index::KEEP;
pub(super) const KEEP_CALLS: i64 = native_index::KEEP_CALLS;
/// Compaction is worth it once this share of the file is free pages...
const FREE_SHARE: f64 = 0.3;

/// How much one step may do.
#[derive(Debug, Clone, Copy)]
pub(super) struct Bounds {
    /// Rows let go in one transaction.
    pub(super) batch: i64,
    /// The smallest file worth compacting.
    pub(super) floor: i64,
    /// Free pages handed back in one step.
    pub(super) pages: i64,
}

impl Default for Bounds {
    /// A batch holds the index a few milliseconds; a file under 64 MB isn't worth rebuilding;
    /// pages go back 8 MB at a time (at SQLite's usual 4 KB page).
    fn default() -> Self {
        Self {
            batch: 250,
            floor: 64 << 20,
            pages: 2048,
        }
    }
}
/// A pause between batches, so writers waiting on the index go first.
const BREATHE: Duration = Duration::from_millis(200);
/// The first pass after the box starts, and then one a day.
const FIRST: Duration = Duration::from_secs(15 * 60);
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where a pass has got to. It lives in memory: after a restart a pass starts over, and finds
/// the work already done.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pass {
    /// The look through steps for turns that began before the cutoff but are kept.
    steps: Steps,
    /// Compaction started: it runs until the free pages are all handed back.
    compacting: bool,
    /// Tries at handing the WAL's space back while a reader still held it.
    checkpoints: u8,
    /// The file was just read through (`read_through`), for the step that goes through all of it.
    pub(super) may_rebuild: bool,
}

/// How far the look through settled turns' steps has got: it goes a range of rows at a time, so
/// no step holds the index long.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Steps {
    /// Rows up to this one have been looked at.
    after: i64,
    done: bool,
}

/// What one step did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Rows let go, or pages handed back: there may be more.
    Worked,
    /// Nothing left to do on this pass.
    Done,
    /// The next step goes through the whole file, holding Insights: it's to be read through first
    /// (`may_rebuild`), without holding anything.
    Rebuild,
}

/// When an index made before #5499 was rebuilt: never again.
const REBUILT: &str = "keep-rebuilt";
/// How often a rebuild was begun without finishing: the box can be stopped in the middle of one,
/// and does it again, but not for ever.
const REBUILD_TRIES: &str = "keep-rebuild-tries";
/// The same for the rebuild once its bodies are slimmed.
const SLIM_REBUILD_TRIES: &str = "keep-slim-rebuild-tries";
const MOST_TRIES: i64 = 3;
/// How often the move was begun, and when last: once cut short `MOST_TRIES` times, it's done again
/// once a day, not at every start.
const MOVE_TRIES: &str = "keep-move-tries";

/// The file's pages, as SQLite counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pages {
    pub(super) size: i64,
    pub(super) count: i64,
    pub(super) free: i64,
    /// Free pages can be handed back a few at a time (`auto_vacuum=INCREMENTAL`).
    pub(super) incremental: bool,
}

impl Pages {
    pub(super) fn read(db: &Connection) -> Result<Self> {
        let pragma = |name: &str| -> Result<i64> {
            Ok(db.pragma_query_value(None, name, |row| row.get(0))?)
        };
        Ok(Self {
            size: pragma("page_size")?,
            count: pragma("page_count")?,
            free: pragma("freelist_count")?,
            incremental: pragma("auto_vacuum")? == 2,
        })
    }

    pub(super) fn bytes(&self) -> i64 {
        self.size * self.count
    }

    /// Worth compacting: enough of a big enough file is free.
    pub(super) fn due(&self, floor: i64) -> bool {
        self.bytes() >= floor && self.free as f64 >= self.count as f64 * FREE_SHARE
    }
}

impl Service {
    /// One step of keeping the index bounded: a batch of old rows let go, or a few free pages
    /// handed back. Each holds the index only for its one transaction.
    pub(super) fn keep_step(&self, now: i64, pass: &mut Pass, bounds: Bounds) -> Result<Step> {
        let _gate = self.gate.lock().expect("insights gate");
        let mut db = self.open()?;
        // COMPAT(2027-03-11): (Still the index from before #5574: kept bounded as before, then moved to its new path.)
        // Goes when all supported peers, clients and rollback releases use the replacement.
        let older = !slims(&db);
        if !older && let Err(error) = self.forget_older_index() {
            eprintln!("Couldn't let go of Insights' older index: {error}");
        }
        // (Folded only once this release is confirmed: the release before it reads records only.)
        let fold = !older && !self.on_trial();
        // COMPAT(0.8.1): what 0.7 kept of how far it had read goes then too: nothing reads it here.
        if fold {
            db.execute("DELETE FROM state WHERE key IN ('prices-v1', 'scan/lineage-v1') OR key GLOB 'scan/transcript-v1/*'
                OR key GLOB 'scan/engine-v2/*' OR key GLOB 'scan/antigravity-v1/*'", [])?;
        }
        let step = self.keep_index(&mut db, now, pass, bounds, older, fold)?;
        // (Moved only once this release is confirmed: moved on trial, a rollback left the older
        // index in use, and what it kept there was gone once a later release came back to the
        // moved one.)
        if older && step == Step::Done && !self.on_trial() {
            return self.move_index(db, now, pass);
        }
        Ok(step)
    }

    /// While this release can still be gone back from.
    fn on_trial(&self) -> bool {
        kuvo_store::kuvo_updates::on_trial(&self.home)
    }

    /// COMPAT(2027-03-11): One step of keeping `db` bounded; on the `older` index (from before #5574) only what the
    /// release before it did: the year's records let go, and the space handed back. Records are
    /// folded into rollups if `fold`.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    fn keep_index(
        &self,
        db: &mut Connection,
        now: i64,
        pass: &mut Pass,
        bounds: Bounds,
        older: bool,
        fold: bool,
    ) -> Result<Step> {
        if !pass.compacting {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let worked = let_go(&tx, now, bounds.batch, &mut pass.steps, older, fold)?;
            tx.commit()?;
            rollup::kill_point("committed");
            if worked {
                return Ok(Step::Worked);
            }
            let pages = Pages::read(&db)?;
            // (A file too small to rebuild when its bodies are slimmed never needs it: it grows
            // with slim records from then on.)
            if pages.bytes() < bounds.floor
                && !older
                && get(&db, SLIMMED)?.is_some_and(|walked| walked.is_null())
                && get(&db, SLIM_REBUILT)?.is_none()
            {
                set(&db, SLIM_REBUILT, &json!(now))?;
            }
            if !pages.due(bounds.floor) && !slim_rebuild(&db, &pages, bounds.floor)? {
                return Ok(Step::Done);
            }
            pass.compacting = true;
        }
        let pages = Pages::read(&db)?;
        // Once its bodies are slimmed, a big file is rebuilt once: the rows were made smaller
        // where they were, which frees no page (#5574).
        let slimmed = slim_rebuild(&db, &pages, bounds.floor)?;
        if pages.free == 0 && !slimmed {
            // (Hands the WAL's space back too: compaction wrote its pages through it. A reader
            // still on an older snapshot holds it: tried again a few steps later.)
            let held: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
            if held != 0 && pass.checkpoints < 10 {
                pass.checkpoints += 1;
                return Ok(Step::Worked);
            }
            pass.compacting = false;
            return Ok(Step::Done);
        }
        if pages.incremental && !slimmed {
            // (The pragma hands back one page per row it returns: all of them are read.)
            let mut vacuum = db.prepare(&format!("PRAGMA incremental_vacuum({})", bounds.pages))?;
            let mut pages = vacuum.query([])?;
            while pages.next()?.is_some() {}
        } else {
            // Once per file made before #5499 (newer ones hand pages back from the start), and once
            // its bodies are slimmed (#5574): a full rebuild switches it to handing pages back in
            // steps, and leaves no free page. Cut short, it leaves the file as it was, and is
            // done again. It needs room for a copy of what's kept, and its log.
            if get(&db, REBUILT)?.is_some() && !slimmed {
                pass.compacting = false;
                return Ok(Step::Done);
            }
            if !pass.may_rebuild {
                return Ok(Step::Rebuild);
            }
            let kept = ((pages.count - pages.free) * pages.size) as u64;
            let folder = self.home.join("agents/usage");
            let room = |at: &Path| kuvo_os::platform::available_space(at).unwrap_or(0) >= 2 * kept;
            if !room(&folder) || !room(&sqlite_temp_folder()) {
                eprintln!("Insights' usage database isn't compacted: not enough free disk space.");
                pass.compacting = false;
                return Ok(Step::Done);
            }
            let counter = if slimmed { SLIM_REBUILD_TRIES } else { REBUILD_TRIES };
            let tries = tries(&db, counter)?;
            if tries >= MOST_TRIES {
                eprintln!("Insights' usage database isn't compacted: it was cut short {tries} times.");
                pass.compacting = false;
                return Ok(Step::Done);
            }
            set(&db, counter, &json!(tries + 1))?;
            pass.may_rebuild = false;
            eprintln!("Compacting Insights' usage database ({} MB).", pages.bytes() >> 20);
            rollup::kill_point("rebuilding");
            let started = std::time::Instant::now();
            if let Err(error) = db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; VACUUM;") {
                // (It wasn't cut short: it said why it couldn't.)
                set(&db, counter, &json!(tries))?;
                return Err(error.into());
            }
            rollup::kill_point("rebuilt");
            set(&db, REBUILT, &json!(now))?;
            if !older {
                set(&db, SLIM_REBUILT, &json!(now))?;
            }
            set(&db, counter, &Value::Null)?;
            eprintln!(
                "Compacted Insights' usage database to {} MB in {:.1} s.",
                Pages::read(&db)?.bytes() >> 20,
                started.elapsed().as_secs_f64()
            );
        }
        Ok(Step::Worked)
    }

    /// COMPAT(2027-03-11): Moves the index from before #5574 to its new path (`INDEX`), once, after the release is
    /// confirmed: copied whole, it's read and written there from then on, and its bodies slimmed
    /// there a batch at a time. The older one is left as it was. The copy holds Insights while it's made,
    /// so nothing is written to the older index that the copy lacks; it needs room for a copy. One
    /// cut short leaves the older index as the one in use, and is made again.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    fn move_index(&self, db: Index, now: i64, pass: &mut Pass) -> Result<Step> {
        let tried = get(&db, MOVE_TRIES)?;
        let [tries, last] = [0, 1].map(|at| tried.as_ref().and_then(|tried| tried[at].as_i64()).unwrap_or(0));
        if tries >= MOST_TRIES && (now - last).abs() < DAY {
            return Ok(Step::Done);
        }
        if !pass.may_rebuild {
            return Ok(Step::Rebuild);
        }
        let folder = self.home.join("agents/usage");
        let partial = folder.join(format!("{INDEX}.partial"));
        if let Err(error) = std::fs::remove_file(&partial)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        let pages = Pages::read(&db)?;
        let kept = ((pages.count - pages.free) * pages.size) as u64;
        if kuvo_os::platform::available_space(&folder).unwrap_or(0) < 2 * kept {
            eprintln!("Insights' usage database isn't moved to its new format: not enough free disk space.");
            return Ok(Step::Done);
        }
        pass.may_rebuild = false;
        eprintln!("Moving Insights' usage database to its smaller format ({} MB).", pages.bytes() >> 20);
        let started = std::time::Instant::now();
        set(&db, MOVE_TRIES, &json!([tries + 1, now]))?;
        // (The copy hands its free pages back in steps from then on.)
        db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL")?;
        db.execute("VACUUM INTO ?", [partial.to_string_lossy()])?;
        db.close();
        rollup::kill_point("copied");
        kuvo_store::files::sync_file_through(&partial, &self.home)?;
        let index = folder.join(INDEX);
        std::fs::rename(&partial, &index)?;
        kuvo_store::files::sync_parent(&index)?;
        eprintln!("Moved Insights' usage database in {:.1} s.", started.elapsed().as_secs_f64());
        rollup::kill_point("moved");
        Ok(Step::Worked)
    }

    /// COMPAT(2027-03-11): The index from before #5574, once moved, goes; never while this release can still be gone
    /// back from (`on_trial`), when the release it would go back to reads it.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    fn forget_older_index(&self) -> Result<()> {
        if self.on_trial() {
            return Ok(());
        }
        let older = self.home.join("agents/usage").join(OLDER_INDEX);
        for suffix in ["", "-wal", "-shm"] {
            let mut path = older.clone().into_os_string();
            path.push(suffix);
            if let Err(error) = std::fs::remove_file(&path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error.into());
            }
        }
        Ok(())
    }

    /// Keeps the index bounded in the background: a pass some time after the box starts, and then
    /// one a day.
    pub fn keep_bounded(&self) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let mut wait = FIRST;
            loop {
                timer_fires::sleep(Timer::UsageInsightsKeep, wait).await;
                wait = EVERY;
                if let Err(error) = service.keep_pass(BREATHE, Bounds::default()).await {
                    eprintln!("Couldn't keep Insights bounded: {error}");
                }
            }
        })
    }

    /// One pass, from wherever the index is to nothing left to do, a step at a time.
    pub(super) async fn keep_pass(
        &self,
        breathe: Duration,
        bounds: Bounds,
    ) -> std::result::Result<(), String> {
        let mut pass = Pass::default();
        loop {
            let service = self.clone();
            let long = pass.may_rebuild;
            let work = move || {
                let step = service
                    .keep_step(kuvo_store::now_ms(), &mut pass, bounds)
                    .map_err(|e| e.to_string());
                (step, pass)
            };
            // (What goes through the whole file can take minutes: on a thread of its own.)
            let (step, kept) = if long {
                kuvo_os::threads::own_thread("insights-keep", work).await.map_err(|e| e.to_string())?
            } else {
                tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())?
            };
            pass = kept;
            match step? {
                Step::Done => return Ok(()),
                Step::Rebuild => {
                    let path = index_path(&self.home);
                    kuvo_os::threads::own_thread("insights-keep", move || read_through(&path))
                        .await
                        .map_err(|e| e.to_string())?;
                    pass.may_rebuild = true;
                }
                Step::Worked => {}
            }
            timer_fires::sleep(Timer::UsageInsightsKeep, breathe).await;
        }
    }
}

/// Reads a file from end to end, so the system has it at hand: going through all of it takes a
/// disk many times longer in the database's order than in the file's, and Insights is held for it.
/// (Only for speed: what can't be read is read by the step itself.)
fn read_through(path: &Path) {
    if let Ok(mut file) = std::fs::File::open(path) {
        let mut reader = std::io::BufReader::with_capacity(1 << 20, &mut file);
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
    }
}

/// Whether the file is to be rebuilt once for its slimmed bodies: they're all slimmed, it's big
/// enough, and it hasn't been rebuilt since (`SLIM_REBUILT`), nor cut short every time.
fn slim_rebuild(db: &Connection, pages: &Pages, floor: i64) -> Result<bool> {
    Ok(pages.bytes() >= floor
        && get(db, SLIMMED)?.is_some_and(|walked| walked.is_null())
        && get(db, SLIM_REBUILT)?.is_none()
        && tries(db, SLIM_REBUILD_TRIES)? < MOST_TRIES)
}

fn tries(db: &Connection, counter: &str) -> Result<i64> {
    Ok(get(db, counter)?.and_then(|n| n.as_i64()).unwrap_or(0))
}

/// Where SQLite writes a rebuild's temporary copy.
fn sqlite_temp_folder() -> std::path::PathBuf {
    if cfg!(windows) {
        return std::env::temp_dir();
    }
    // (SQLite's own order on Unix: SQLITE_TMPDIR, TMPDIR, then /var/tmp, /usr/tmp and /tmp.)
    ["SQLITE_TMPDIR", "TMPDIR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .chain(["/var/tmp", "/usr/tmp", "/tmp"].map(std::path::PathBuf::from))
        .find(|folder| folder.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

/// Lets go of one batch of rows no view reads any more, each kind only once the kind before has
/// none left: usage records (with their steps) older than a year; then the coding agents' calls
/// (with their prices) older than `KEEP_CALLS`, which settles the turns begun before them (their
/// records stay as they were read, `native_index::SETTLED`); then (looking through steps a range at
/// a time) the steps of settled turns; then, if `fold`, records older than 40 days folded into
/// rollups (`rollup`), and the keys of those a year old let go; then, once, the bodies of records
/// written before #5574 are slimmed (`slim`); then what conversations without usage were for
/// (`projects`). Returns whether there was anything to do.
/// (A record and its step, a call and its price, or calls and how far they've gone, always go in
/// the same transaction.)
fn let_go(
    tx: &Connection,
    now: i64,
    batch: i64,
    steps: &mut Steps,
    older: bool,
    fold: bool,
) -> Result<bool> {
    let cutoff = now - KEEP;
    // A record that hides a kept one (`supersedes` it) stays while that one is kept:
    // without it, the kept record would count again.
    let records = {
        let mut query = tx.prepare_cached(
            "SELECT rowid,key FROM event e WHERE e.at<?1
             AND NOT EXISTS (SELECT 1 FROM event kept WHERE kept.key=e.supersedes AND kept.at>=?1)
             ORDER BY e.at LIMIT ?2",
        )?;
        query
            .query_map(params![cutoff, batch], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if !records.is_empty() {
        let mut record = tx.prepare_cached("DELETE FROM event WHERE rowid=?")?;
        let mut step = tx.prepare_cached("DELETE FROM native_step WHERE key=?")?;
        for (rowid, key) in &records {
            record.execute([rowid])?;
            step.execute([key])?;
        }
        return Ok(true);
    }
    // COMPAT(2027-03-11): (The index from before #5574 is kept as the release before it kept it, so it's read the
    // same going back.)
    // Goes when all supported peers, clients and rollback releases use the replacement.
    if older {
        return Ok(false);
    }
    // Rollups a year old, as the records.
    if rollup::let_go(tx, cutoff, batch)? {
        return Ok(true);
    }
    // The calls: a turn is read from its calls (`native_index::candidates`) only while none it
    // could be read from has gone, so calls go with how far they've gone (`SETTLED`), and a turn
    // begun before that is never read from them again. Its records were read while every call
    // was there, and stay. (An outside call and its twin in a Kuvo log are copies of one call, at
    // the same time: they go together.)
    let calls_cutoff = now - KEEP_CALLS;
    let calls = {
        let mut query = tx.prepare_cached(
            "SELECT rowid,source,position,ordinal FROM native_call WHERE at<? ORDER BY at LIMIT ?",
        )?;
        query
            .query_map(params![calls_cutoff, batch], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let settled = native_index::settled(tx)?;
    if !calls.is_empty() {
        set(tx, native_index::SETTLED, &json!(settled.unwrap_or(i64::MIN).max(calls_cutoff)))?;
        forget_calls(tx, &calls)?;
        return Ok(true);
    }
    // The steps of settled turns: never read again. Looked through a range of rows at a time, so
    // no step holds the index long (an index on their start would take seconds to build on a
    // big file).
    if let Some(settled) = settled
        && !steps.done
    {
        let window = batch * 40;
        let (last, seen): (Option<i64>, i64) = tx.query_row(
            "SELECT MAX(rowid),COUNT(*) FROM (SELECT rowid FROM native_step WHERE rowid>?1 ORDER BY rowid LIMIT ?2)",
            params![steps.after, window],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut gone = 0;
        if let Some(last) = last {
            // (The same rule as `settled_turn`.)
            gone = tx.execute(
                "DELETE FROM native_step WHERE rowid>?1 AND rowid<=?2 AND created-1000<?3",
                params![steps.after, last, settled],
            )?;
            steps.after = last;
        }
        steps.done = seen < window;
        if gone > 0 || !steps.done {
            return Ok(true);
        }
    }
    if fold
        && (rollup::fold(tx, now - rollup::FOLD_AFTER, batch)?
            || rollup::sweep(tx, now, cutoff, batch * 40)?)
    {
        return Ok(true);
    }
    Ok(slim_bodies(tx, batch * 4)? || projects::let_go(tx, cutoff, batch)?)
}

/// How far the slimming of bodies written before #5574 has got: the last row looked at, and how
/// many it slimmed; `null` once done.
const SLIMMED: &str = "keep-slimmed";
/// The file was rebuilt once its bodies were slimmed (or there was nothing to give back).
const SLIM_REBUILT: &str = "keep-slim-rebuilt";

/// Slims a range of records' bodies written before #5574, from where the last range ended. Each
/// is kept slim only if it rebuilds to the same text (`slim::slim`); records written since are
/// slim already. Returns whether there was anything to do.
fn slim_bodies(tx: &Connection, window: i64) -> Result<bool> {
    let walked = get(tx, SLIMMED)?;
    if walked.as_ref().is_some_and(Value::is_null) {
        return Ok(false);
    }
    let after = walked.as_ref().and_then(|v| v[0].as_i64()).unwrap_or(i64::MIN);
    let mut slimmed = walked.as_ref().and_then(|v| v[1].as_i64()).unwrap_or(0);
    let rows = {
        let mut query = tx.prepare_cached(&format!(
            "SELECT rowid,{} FROM event WHERE rowid>? ORDER BY rowid LIMIT ?",
            body_columns("event")
        ))?;
        query
            .query_map(params![after, window], |r| {
                let body: String = r.get(1)?;
                Ok((r.get::<_, i64>(0)?, body, slim::Mirror::read(r, 2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut update = tx.prepare_cached("UPDATE event SET body=? WHERE rowid=?")?;
    for (rowid, body, mirror) in &rows {
        let kept = slim::slim(&slim::full(body, mirror), mirror);
        if kept.len() < body.len() {
            update.execute(params![kept, rowid])?;
            slimmed += 1;
        }
    }
    match rows.last() {
        Some((last, ..)) if rows.len() as i64 == window => {
            set(tx, SLIMMED, &json!([last, slimmed]))?;
        }
        _ => {
            set(tx, SLIMMED, &Value::Null)?;
            // (Nothing slimmed, nothing to give back: no rebuild.)
            if slimmed == 0 {
                set(tx, SLIM_REBUILT, &json!(true))?;
            }
        }
    }
    Ok(true)
}

/// Calls, with their prices.
fn forget_calls(tx: &Connection, calls: &[(i64, String, i64, i64)]) -> Result<u64> {
    let mut price = tx.prepare_cached(
        "DELETE FROM native_price WHERE source=? AND position=? AND ordinal=?",
    )?;
    let mut call = tx.prepare_cached("DELETE FROM native_call WHERE rowid=?")?;
    for (rowid, source, position, ordinal) in calls {
        price.execute(params![source, position, ordinal])?;
        call.execute([rowid])?;
    }
    Ok(calls.len() as u64)
}

#[cfg(test)]
#[path = "insight_keep_tests.rs"]
mod tests;
