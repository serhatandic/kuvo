//! Records older than 40 days, folded into quarter-hour rollups (#5599). A rollup keeps what
//! every view groups or filters by (the conversation, its computer, bot, title, provider, account,
//! model, agent, skills and line, whether it's a person's message) and the sums and counts the
//! views add up, so every chart and total reads the same from it as from the records it holds.
//! What a rollup can't give is the calls themselves: a conversation's list of calls stops at 40
//! days, and says so (`OLDER_CALLS`).
//!
//! A record is folded, or dropped as a copy, in the same transaction as it's deleted, with its key
//! kept (`insight_folded`): a record whose key is kept never comes back (from a peer, a transcript
//! read again, or a backup), so nothing counts twice, and a box killed mid-way leaves the record or
//! its rollup, never both and never neither.
use super::*;
pub(super) use kuvo_store::insight_rollup::{BUCKET, key_hash};

/// Records older than this are folded: as long as the coding agents' calls are kept, so a turn is
/// settled (`native_index::SETTLED`) before its records are folded.
pub(super) const FOLD_AFTER: i64 = native_index::KEEP_CALLS;

/// What a conversation's list of calls says where its calls older than `FOLD_AFTER` were.
pub(super) const OLDER_CALLS: &str = "Calls older than 40 days are kept as totals only.";

pub(super) fn schema(db: &Connection) -> rusqlite::Result<()> {
    kuvo_store::insight_rollup::schema_in(db, "main")?;
    // 105 and 106 name the columns they insert in insight_rollup, but insert into
    // insight_folded by position. Leave those three columns alone on rollback.
    let grouped: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('insight_rollup') WHERE name='group_id')",
        [],
        |r| r.get(0),
    )?;
    if !grouped {
        db.execute_batch("ALTER TABLE insight_rollup ADD COLUMN group_id INTEGER")?;
    }
    // A group belongs to one computer. Its id is local and survives VACUUM and relabelling.
    // Match copies by the folded hashes. In {a,b} and {b,c}, only b's own contribution
    // tells us what to count once. No names, call bodies or other grouping fields are copied.
    // Betas that don't sweep deletion marks can still run the triggers. A mark
    // past the original call's lifetime must stop blocking a later observation.
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS insight_part(
            group_id INTEGER NOT NULL, h INTEGER NOT NULL, hidden INTEGER, partial INTEGER NOT NULL,
            cost REAL, tokens INTEGER, input INTEGER, cache_read INTEGER, cache_write INTEGER,
            output INTEGER, processed INTEGER, PRIMARY KEY(group_id,h)
         ) WITHOUT ROWID;
         CREATE TRIGGER IF NOT EXISTS insight_parts_expire AFTER DELETE ON insight_rollup
         WHEN OLD.group_id IS NOT NULL BEGIN
            DELETE FROM insight_part WHERE group_id=OLD.group_id;
         END;
         CREATE TABLE IF NOT EXISTS insight_deleted(
            key BLOB PRIMARY KEY, at INTEGER NOT NULL, deleted INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS insight_deleted_time ON insight_deleted(at);
         CREATE TRIGGER IF NOT EXISTS insight_deleted_copy BEFORE INSERT ON event
         WHEN NEW.sender IS NOT NULL AND EXISTS(
            SELECT 1 FROM insight_deleted WHERE key=unhex(NEW.key)
             AND at>=CAST(unixepoch('subsec')*1000 AS INTEGER)-{keep})
         BEGIN SELECT RAISE(IGNORE); END;
         CREATE TRIGGER IF NOT EXISTS insight_deleted_return AFTER INSERT ON event
         WHEN NEW.sender IS NULL BEGIN DELETE FROM insight_deleted WHERE key=unhex(NEW.key); END;
         CREATE TRIGGER IF NOT EXISTS insight_deleted_local AFTER UPDATE OF sender ON event
         WHEN NEW.sender IS NULL BEGIN DELETE FROM insight_deleted WHERE key=unhex(NEW.key); END;",
        keep = native_index::KEEP,
    ))
}

/// The records the views read, as one table named `event`: the records kept whole, and the
/// rollups, each with how many records it holds (`n`) and how many of those are unpriced or
/// partial. With `lineage`, also each one's line (`root`) and whether its bot owns it (`bot_own`);
/// `index` is the index the records are read through. Without `rollups` (an index no box of
/// #5599 has opened yet), only the records.
pub(super) fn records(lineage: bool, index: Option<&str>, rollups: bool) -> String {
    let line = |raw: bool| match (lineage, raw) {
        (false, _) => "",
        (true, true) => {
            ",json_extract(body,'$.root') AS root,json_extract(body,'$.botOwn') AS bot_own"
        }
        (true, false) => ",root,bot_own",
    };
    const SHARED: &str = "session,computer,bot,bot_name,title,provider,account,model,agent,human,skills,cost,tokens,input,cache_read,cache_write,output,processed";
    let indexed = index
        .map(|index| format!(" INDEXED BY {index}"))
        .unwrap_or_default();
    let raw = format!(
        "SELECT key,supersedes,at,at AS last,{SHARED},1 AS n,cost IS NULL AS unpriced,partial{} FROM event{indexed}",
        line(true)
    );
    if !rollups {
        return format!("({raw}) AS event");
    }
    format!(
        "({raw} UNION ALL SELECT NULL,NULL,at,last,{SHARED},n,unpriced,partial{} FROM insight_rollup) AS event",
        line(false)
    )
}

/// Whether a record may not be written: it was folded (or dropped as a copy), or what it hides was
/// counted in its place.
pub(super) fn folded(db: &Connection, key: &str, supersedes: Option<&str>) -> Result<bool> {
    let mut query = db.prepare_cached("SELECT superseded FROM insight_folded WHERE h=?")?;
    let mut kept = |key: &str| -> Result<Option<bool>> {
        Ok(query.query_row([key_hash(key)], |r| r.get(0)).optional()?)
    };
    if kept(key)?.is_some() {
        return Ok(true);
    }
    // (A turn's record hidden by its calls' records is kept as superseded: its other calls still
    // count. One counted itself hides nothing.)
    Ok(match supersedes {
        Some(hidden) => kept(hidden)? == Some(false),
        None => false,
    })
}

/// Where a test kills the box (`killed_at`): nowhere otherwise.
pub(super) fn kill_point(_at: &str) {
    #[cfg(test)]
    if std::env::var("INSIGHTS_TEST_KILL_AT").is_ok_and(|at| at == _at) {
        std::process::abort();
    }
}

/// What a rollup is grouped by.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Group {
    at: i64,
    session: String,
    computer: String,
    bot: Option<String>,
    bot_name: Option<String>,
    title: Option<String>,
    provider: String,
    account: Option<String>,
    model: Option<String>,
    agent: Option<String>,
    human: bool,
    skills: String,
    root: Option<String>,
    bot_own: Option<i64>,
}

/// What a rollup adds up. A sum stays empty while every record's value is (as SQL's `SUM`).
#[derive(Default)]
struct Totals {
    parts: Vec<Part>,
    last: i64,
    n: i64,
    unpriced: i64,
    partial: i64,
    cost: Option<f64>,
    sums: [Option<i64>; 6],
}

struct Part {
    h: i64,
    hidden: Option<i64>,
    partial: bool,
    cost: Option<f64>,
    sums: [Option<i64>; 6],
}

fn plus<T: std::ops::Add<Output = T>>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, None) => a,
        (None, b) => b,
    }
}

/// One record as it's folded.
struct Folding {
    rowid: i64,
    key: String,
    supersedes: Option<String>,
    group: Group,
    at: i64,
    partial: bool,
    cost: Option<f64>,
    sums: [Option<i64>; 6],
}

/// Folds one batch of records older than `cutoff` (oldest first) into their rollups, in `tx`.
/// Each record is folded and its key kept; or, if it was folded already (a copy from a peer or a
/// backup) or is hidden by a call's record (`supersedes`), dropped. A record that hides another
/// takes the other with it. Returns whether there was anything to do.
pub(super) fn fold(tx: &Connection, cutoff: i64, batch: i64) -> Result<bool> {
    let rows = {
        let mut query = tx.prepare_cached(
            "SELECT rowid,key,supersedes,at,session,computer,bot,bot_name,title,provider,account,model,agent,human,skills,
             cost,tokens,input,cache_read,cache_write,output,processed,partial,json_extract(body,'$.root'),json_extract(body,'$.botOwn')
             FROM event WHERE at<? ORDER BY at LIMIT ?",
        )?;
        query
            .query_map(params![cutoff, batch], |r| {
                let at: i64 = r.get(3)?;
                Ok(Folding {
                    rowid: r.get(0)?,
                    key: r.get(1)?,
                    supersedes: r.get(2)?,
                    at,
                    group: Group {
                        at: at - at.rem_euclid(BUCKET),
                        session: r.get(4)?,
                        computer: r.get(5)?,
                        bot: r.get(6)?,
                        bot_name: r.get(7)?,
                        title: r.get(8)?,
                        provider: r.get(9)?,
                        account: r.get(10)?,
                        model: r.get(11)?,
                        agent: r.get(12)?,
                        human: r.get(13)?,
                        skills: r.get(14)?,
                        root: r.get(23)?,
                        bot_own: r.get(24)?,
                    },
                    cost: r.get(15)?,
                    sums: [
                        r.get(16)?,
                        r.get(17)?,
                        r.get(18)?,
                        r.get(19)?,
                        r.get(20)?,
                        r.get(21)?,
                    ],
                    partial: r.get(22)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if rows.is_empty() {
        return Ok(false);
    }
    kill_point("read");
    let mut groups = BTreeMap::<Group, Totals>::new();
    {
        let mut hides =
            tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM event WHERE supersedes=?)")?;
        let mut keep = tx.prepare_cached("INSERT OR IGNORE INTO insight_folded VALUES(?,?,?)")?;
        let mut forget = tx.prepare_cached("DELETE FROM event WHERE rowid=?")?;
        let mut forget_key = tx.prepare_cached("DELETE FROM event WHERE key=?")?;
        let mut step = tx.prepare_cached("DELETE FROM native_step WHERE key=?")?;
        for record in rows {
            forget.execute([record.rowid])?;
            step.execute([&record.key])?;
            if folded(tx, &record.key, record.supersedes.as_deref())? {
                // (A copy of one already counted.)
                continue;
            }
            if hides.query_row([&record.key], |r| r.get::<_, bool>(0))? {
                // A turn's record hidden by its calls' records: they count, and keep it gone
                // when they're folded.
                continue;
            }
            let h = key_hash(&record.key);
            let hidden_hash = record.supersedes.as_deref().map(key_hash);
            keep.execute(params![h, record.at, false])?;
            if let Some(hidden) = &record.supersedes {
                keep.execute(params![hidden_hash, record.at, true])?;
                forget_key.execute([hidden])?;
                step.execute([hidden])?;
            }
            let totals = groups.entry(record.group).or_default();
            totals.parts.push(Part {
                h,
                hidden: hidden_hash,
                partial: record.partial,
                cost: record.cost,
                sums: record.sums,
            });
            totals.last = totals.last.max(record.at);
            totals.n += 1;
            totals.unpriced += i64::from(record.cost.is_none());
            totals.partial += i64::from(record.partial);
            totals.cost = plus(totals.cost, record.cost);
            for (sum, value) in totals.sums.iter_mut().zip(record.sums) {
                *sum = plus(*sum, value);
            }
        }
    }
    kill_point("kept");
    let mut add = tx.prepare_cached(
        "UPDATE insight_rollup SET last=MAX(last,?1),n=n+?2,unpriced=unpriced+?3,partial=partial+?4,
         cost=CASE WHEN ?5 IS NULL THEN cost ELSE COALESCE(cost,0)+?5 END,
         tokens=CASE WHEN ?6 IS NULL THEN tokens ELSE COALESCE(tokens,0)+?6 END,
         input=CASE WHEN ?7 IS NULL THEN input ELSE COALESCE(input,0)+?7 END,
         cache_read=CASE WHEN ?8 IS NULL THEN cache_read ELSE COALESCE(cache_read,0)+?8 END,
         cache_write=CASE WHEN ?9 IS NULL THEN cache_write ELSE COALESCE(cache_write,0)+?9 END,
         output=CASE WHEN ?10 IS NULL THEN output ELSE COALESCE(output,0)+?10 END,
         processed=CASE WHEN ?11 IS NULL THEN processed ELSE COALESCE(processed,0)+?11 END
         WHERE rowid=(SELECT rowid FROM insight_rollup WHERE at=?12 AND session=?13 AND computer=?14 AND bot IS ?15
          AND bot_name IS ?16 AND title IS ?17 AND provider=?18 AND account IS ?19 AND model IS ?20 AND agent IS ?21
          AND human=?22 AND skills=?23 AND root IS ?24 AND bot_own IS ?25 AND group_id IS NOT NULL LIMIT 1)
         RETURNING group_id",
    )?;
    // Every numbered group has parts in this transaction. The last id is at the end of
    // their primary key index. A legacy group stays separate, with unknown membership.
    let mut insert = tx.prepare_cached(
        "INSERT INTO insight_rollup(last,n,unpriced,partial,cost,tokens,input,cache_read,cache_write,output,processed,
         at,session,computer,bot,bot_name,title,provider,account,model,agent,human,skills,root,bot_own,group_id)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,
          (SELECT COALESCE(MAX(group_id),0)+1 FROM insight_part)) RETURNING group_id",
    )?;
    let mut part = tx.prepare_cached(
        "INSERT INTO insight_part(group_id,h,hidden,partial,cost,tokens,input,cache_read,cache_write,output,processed)
         VALUES(?,?,?,?,?,?,?,?,?,?,?)",
    )?;
    for (g, t) in &groups {
        let [tokens, input, cache_read, cache_write, output, processed] = t.sums;
        let values = params![
            t.last,
            t.n,
            t.unpriced,
            t.partial,
            t.cost,
            tokens,
            input,
            cache_read,
            cache_write,
            output,
            processed,
            g.at,
            g.session,
            g.computer,
            g.bot,
            g.bot_name,
            g.title,
            g.provider,
            g.account,
            g.model,
            g.agent,
            g.human,
            g.skills,
            g.root,
            g.bot_own
        ];
        let group: i64 = match add.query_row(values, |r| r.get(0)).optional()? {
            Some(id) => id,
            None => insert.query_row(values, |r| r.get(0))?,
        };
        for p in &t.parts {
            let [tokens, input, cache_read, cache_write, output, processed] = p.sums;
            part.execute(params![
                group,
                p.h,
                p.hidden,
                p.partial,
                p.cost,
                tokens,
                input,
                cache_read,
                cache_write,
                output,
                processed
            ])?;
        }
        kill_point("rollup");
    }
    kill_point("folded");
    Ok(true)
}

/// Rollups, and the keys of records folded, a year old go as the records do. Returns whether
/// there was anything to do.
pub(super) fn let_go(tx: &Connection, cutoff: i64, batch: i64) -> Result<bool> {
    let gone = tx.execute(
        "DELETE FROM insight_rollup WHERE rowid IN (SELECT rowid FROM insight_rollup WHERE at<=? ORDER BY at LIMIT ?)",
        params![cutoff - BUCKET, batch],
    )?;
    if gone > 0 {
        return Ok(true);
    }
    // A correction ages out with the original call, even if it was made much later.
    Ok(tx.execute(
        "DELETE FROM insight_deleted WHERE key IN
         (SELECT key FROM insight_deleted WHERE at<? ORDER BY at LIMIT ?)",
        params![cutoff, batch],
    )? > 0)
}

/// How far the look through folded keys for those a year old has got: `[after, began]`, or when
/// the last look ended.
const SWEPT: &str = "keep-folded-swept";
/// How often folded keys a year old are looked for (no record that old is taken in again).
const SWEEP_EVERY: i64 = 30 * DAY;

/// Looks through a range of folded keys for those a year old, from where the last range ended, if
/// it's time to. Returns whether there was anything to do.
pub(super) fn sweep(tx: &Connection, now: i64, cutoff: i64, window: i64) -> Result<bool> {
    let walked = get(tx, SWEPT)?;
    let after = match walked
        .as_ref()
        .map(|v| (v["after"].as_i64(), v["done"].as_i64()))
    {
        Some((Some(after), _)) => after,
        Some((None, Some(done))) if now - done < SWEEP_EVERY => return Ok(false),
        _ => i64::MIN,
    };
    let (last, seen): (Option<i64>, i64) = tx.query_row(
        "SELECT MAX(h),COUNT(*) FROM (SELECT h FROM insight_folded WHERE h>?1 ORDER BY h LIMIT ?2)",
        params![after, window],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if let Some(last) = last {
        // (A day past what any reader takes in.)
        tx.execute(
            "DELETE FROM insight_folded WHERE h>?1 AND h<=?2 AND at<?3",
            params![after, last, cutoff - DAY],
        )?;
    }
    match last {
        Some(last) if seen == window => set(tx, SWEPT, &json!({"after":last}))?,
        _ => set(tx, SWEPT, &json!({"done":now}))?,
    }
    Ok(true)
}

/// A conversation's line written into its rollups, as it's written into its records
/// (`lineage::take`): its root, and its bot if it has one. (Another name alone changes none.)
pub(super) fn relabel(
    db: &Connection,
    session: &str,
    root: Option<&str>,
    bot: Option<(&str, Option<&str>, bool)>,
) -> Result<()> {
    db.prepare_cached("UPDATE insight_rollup SET root=?2 WHERE session=?1 AND root IS NOT ?2")?
        .execute(params![session, root])?;
    if let Some((bot, name, own)) = bot {
        db.prepare_cached(
            "UPDATE insight_rollup SET bot=?2,bot_name=?3,bot_own=?4 WHERE session=?1 AND (bot IS NOT ?2 OR bot_own IS NOT ?4)",
        )?
        .execute(params![session, bot, name, own.then_some(1)])?;
    }
    Ok(())
}
