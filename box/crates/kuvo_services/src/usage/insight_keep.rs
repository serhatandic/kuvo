//! Insights keeps what its views read, and no more (#5499). The longest any view or route
//! looks back is a year (the 365-day period, in any time zone), and the readers already
//! ignore anything older than `KEEP`. Calls from coding agents run outside Kuvo are read only by
//! the usage history (35 days), so they're kept `KEEP_OWN`. What has aged past these is let go a
//! little at a time while the computer is quiet, and the space it frees is handed back once
//! that's worth it.
//!
//! Nothing is rolled up: no view reads past these, so there are no totals to keep first.
//! Each batch is one transaction, so a crash leaves the index as it was before the batch
//! or after it, and the next pass carries on.
use super::*;
use std::time::Duration;

/// What's older than these no view or route reads, and no reader takes in again.
pub(super) const KEEP: i64 = native_index::KEEP;
pub(super) const KEEP_OWN: i64 = native_index::KEEP_OWN;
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
/// How long Insights must have been unchanged, with no coding-agent turn running, to count as quiet.
const QUIET: Duration = Duration::from_secs(5 * 60);
/// A pause between batches, so writers waiting on the index go first.
const BREATHE: Duration = Duration::from_millis(200);
/// The longest a pass waits for the strict quiet the rebuild needs: then it ends, to try again
/// the next day.
const STRICT_WAIT: Duration = Duration::from_secs(6 * 60 * 60);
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
    /// Insights has been left alone long enough for the one-time rebuild.
    pub(super) may_rebuild: bool,
}

/// How far the look through steps has got: it goes a range of rows at a time, so no step holds
/// the index long (an index on their start would take seconds to build on a big file).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Steps {
    /// The cutoff when the look began: what it found holds for calls older than this.
    cutoff: Option<i64>,
    /// Rows up to this one have been looked at.
    after: i64,
    /// The earliest start among those turns: their calls stay.
    open: Option<i64>,
    done: bool,
}

/// What one step did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Rows let go, or pages handed back: there may be more.
    Worked,
    /// Nothing left to do on this pass.
    Done,
    /// The file is to be rebuilt once (`may_rebuild`), which holds Insights while it runs: it
    /// waits for Insights to be left alone a while.
    Rebuild,
}

/// When an index made before #5499 was rebuilt (or that was tried): never again.
const REBUILT: &str = "keep-rebuilt";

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
        if !pass.compacting {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let worked = let_go(&tx, now, bounds.batch, &mut pass.steps)?;
            tx.commit()?;
            if worked {
                return Ok(Step::Worked);
            }
            if !Pages::read(&db)?.due(bounds.floor) {
                return Ok(Step::Done);
            }
            pass.compacting = true;
        }
        let pages = Pages::read(&db)?;
        if pages.free == 0 {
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
        if pages.incremental {
            // (The pragma hands back one page per row it returns: all of them are read.)
            let mut vacuum = db.prepare(&format!("PRAGMA incremental_vacuum({})", bounds.pages))?;
            let mut pages = vacuum.query([])?;
            while pages.next()?.is_some() {}
        } else {
            // Once per file made before #5499 (newer ones hand pages back from the start): a full
            // rebuild switches it to handing pages back in steps, and leaves no free page. It
            // holds Insights while it runs, so it waits for a long quiet, and is recorded before
            // it starts so it never runs again, even if cut short. It needs room for a copy of
            // what's kept, and its log.
            if get(&db, REBUILT)?.is_some() {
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
            set(&db, REBUILT, &json!(now))?;
            db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; VACUUM;")?;
        }
        Ok(Step::Worked)
    }

    /// Keeps the index bounded in the background: a pass a day, run only while the
    /// computer is quiet, with `busy` saying whether a coding-agent turn is running.
    pub fn keep_bounded(
        &self,
        busy: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let mut wait = FIRST;
            loop {
                timer_fires::sleep(Timer::UsageInsightsKeep, wait).await;
                wait = EVERY;
                let pass =
                    service.keep_pass(&*busy, QUIET, BREATHE, STRICT_WAIT, Bounds::default());
                if let Err(error) = pass.await {
                    eprintln!("Couldn't keep Insights bounded: {error}");
                }
            }
        })
    }

    /// One pass, from wherever the index is to nothing left to do. It waits for quiet before
    /// each run of batches, and stops a run as soon as Insights changes or a turn starts.
    pub(super) async fn keep_pass(
        &self,
        busy: &(dyn Fn() -> bool + Send + Sync),
        quiet: Duration,
        breathe: Duration,
        strict_wait: Duration,
        bounds: Bounds,
    ) -> std::result::Result<(), String> {
        use std::sync::atomic::Ordering::Acquire;
        let mut pass = Pass::default();
        // Before the one-time rebuild, quiet is strict: nobody has asked Insights for anything
        // (a view, folding, a peer's page) for a while either.
        let mut strict = None;
        loop {
            // Quiet: nothing new in Insights for a while, and no turn running now.
            let revision = loop {
                // (A strict quiet that doesn't come today ends the pass: the rebuild waits for
                // tomorrow's, and the next day's retention isn't held up.)
                if strict.is_some_and(|since: tokio::time::Instant| since.elapsed() >= strict_wait) {
                    return Ok(());
                }
                let before = self.summary_revision.load(Acquire);
                timer_fires::sleep(Timer::UsageInsightsKeep, quiet).await;
                let after = self.summary_revision.load(Acquire);
                let asked = Timestamp::now().as_millisecond() - self.activity.load(Acquire);
                let left_alone = strict.is_none() || asked >= quiet.as_millis() as i64;
                if before == after && !busy() && left_alone {
                    break after;
                }
            };
            pass.may_rebuild = strict.is_some();
            loop {
                if busy() || self.summary_revision.load(Acquire) != revision {
                    break;
                }
                let service = self.clone();
                let now = Timestamp::now().as_millisecond();
                let (step, kept) = tokio::task::spawn_blocking(move || {
                    let step = service
                        .keep_step(now, &mut pass, bounds)
                        .map_err(|e| e.to_string());
                    (step, pass)
                })
                .await
                .map_err(|e| e.to_string())?;
                pass = kept;
                match step? {
                    Step::Done => return Ok(()),
                    Step::Worked => {}
                    Step::Rebuild => {
                        strict.get_or_insert_with(tokio::time::Instant::now);
                        break;
                    }
                }
                timer_fires::sleep(Timer::UsageInsightsKeep, breathe).await;
            }
        }
    }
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
/// none left: usage records (with their steps) older than a year, then (looking through steps a
/// range at a time) steps left without one, then the coding agents' own calls (with their prices)
/// older than a year, then those of agents run outside Kuvo older than `KEEP_OWN`. Returns
/// whether there was anything to do.
/// (A record and its step, or a call and its price, always go in the same transaction.)
fn let_go(tx: &Connection, now: i64, batch: i64, steps: &mut Steps) -> Result<bool> {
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
    // A step whose turn began before the cutoff but ended after it keeps its record, and is
    // read again from the agent's calls whenever its conversation changes: so the calls it's read
    // from stay too (`native_index::candidates` reads a second either side of a step). Steps are
    // looked through only when there are calls that old at all.
    if !steps.done {
        let old: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM native_call WHERE at<?)",
            [cutoff - 1000],
            |r| r.get(0),
        )?;
        if !old {
            steps.done = true;
        } else {
            // (The whole look uses the cutoff it began with.)
            let cutoff = *steps.cutoff.get_or_insert(cutoff);
            let window = batch * 40;
            let (last, seen, open): (Option<i64>, i64, Option<i64>) = tx.query_row(
                "SELECT MAX(rowid),COUNT(*),MIN(CASE WHEN created<?3 AND EXISTS
                   (SELECT 1 FROM event e WHERE e.key=w.key AND e.at>=?3) THEN created END)
                 FROM (SELECT rowid,key,created FROM native_step WHERE rowid>?1 ORDER BY rowid LIMIT ?2) w",
                params![steps.after, window, cutoff],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            if let Some(last) = last {
                tx.execute(
                    "DELETE FROM native_step WHERE rowid>?1 AND rowid<=?2 AND created<?3
                     AND NOT EXISTS (SELECT 1 FROM event e WHERE e.key=native_step.key AND e.at>=?3)",
                    params![steps.after, last, cutoff],
                )?;
                steps.after = last;
            }
            steps.open = steps.open.into_iter().chain(open).min();
            steps.done = seen < window;
            return Ok(true);
        }
    }
    let cutoff = steps.cutoff.unwrap_or(cutoff);
    let calls_cutoff = steps.open.map_or(cutoff, |created| created.min(cutoff)) - 1000;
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
    if !calls.is_empty() {
        forget_calls(tx, &calls)?;
        return Ok(true);
    }
    // Outside calls are walked in time order, a window a step, from where the walk got to (kept
    // with what it let go, so a pass after a restart, or the next day's, carries on from there
    // rather than reading Kuvo's own year of calls again). An outside call with a twin in one of
    // Kuvo's own logs (a conversation carried between them) stays as long as the twin: which of
    // the two counts for a turn mustn't change. (It goes with the year's calls.)
    let own_cutoff = now - KEEP_OWN;
    // (Where the walk got to: the time and row of the last call it looked at.)
    let (from, after) = get(tx, WALKED)?
        .and_then(|v| Some((v[0].as_i64()?, v[1].as_i64()?)))
        .unwrap_or((i64::MIN, i64::MIN));
    if from >= own_cutoff {
        return Ok(false);
    }
    let window = {
        let mut query = tx.prepare_cached(
            "SELECT c.rowid,c.source,c.position,c.ordinal,c.at,CASE WHEN c.managed=0 THEN
               NOT EXISTS (SELECT 1 FROM native_call twin WHERE twin.provider=c.provider AND twin.dedup=c.dedup AND twin.managed=1)
               AND NOT EXISTS (SELECT 1 FROM native_call twin WHERE twin.provider=c.provider AND twin.message=c.message AND twin.managed=1)
             ELSE 0 END
             FROM native_call c WHERE c.at>=?1 AND (c.at>?1 OR c.rowid>?2) AND c.at<?3
             ORDER BY c.at,c.rowid LIMIT ?4",
        )?;
        query
            .query_map(params![from, after, own_cutoff, batch], |r| {
                Ok((
                    (
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ),
                    r.get::<_, i64>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    // (A full window ends where the next begins; one cut short is the end of the walk.)
    let full = window.len() as i64 == batch;
    let walked = match window.last() {
        Some(((rowid, ..), at, _)) if full => json!([at, rowid]),
        _ => json!([own_cutoff, i64::MIN]),
    };
    let own = window
        .into_iter()
        .filter(|(_, _, outside)| *outside)
        .map(|(call, _, _)| call)
        .collect::<Vec<_>>();
    forget_calls(tx, &own)?;
    set(tx, WALKED, &walked)?;
    // (The cutoff moves with the clock: a walk that reached it and let nothing go is done.)
    Ok(full || !own.is_empty())
}

/// How far the walk through outside calls has got (`let_go`).
const WALKED: &str = "keep-outside-calls-walked";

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
