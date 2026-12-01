//! Derived native history. Dirty slots are recorded in the same transaction as
//! their inputs, including other slots whose canonical duplicate may change.
use super::super::native_index::CANONICAL;
use super::Result;
use rusqlite::{Connection, OptionalExtension, params};

const SLOT: i64 = 900_000;

// Match SQLite's integer division (toward zero), including a fixture or
// restored clock before the epoch.
pub(super) fn bounds(slot: i64) -> (i64, i64) {
    let at = slot.saturating_mul(SLOT);
    let from = if slot <= 0 {
        at.saturating_sub(SLOT - 1)
    } else {
        at
    };
    let until = if slot < 0 {
        at.saturating_add(1)
    } else {
        at.saturating_add(SLOT)
    };
    (from, until)
}

pub(super) fn schema(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_history_dirty(slot INTEGER PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS native_history_coverage(start INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS native_history_slot(
           slot INTEGER NOT NULL, provider TEXT NOT NULL, model TEXT NOT NULL,
           tokens INTEGER NOT NULL, cost REAL, unknown INTEGER NOT NULL,
           fallback TEXT, traversal TEXT NOT NULL,
           PRIMARY KEY(slot,provider,model));",
    )?;
    // REPLACE needn't fire DELETE triggers. Capture the previous identity
    // before insertion, as well as the new identity after insertion.
    for (name, event, reference, previous) in [
        ("insert_old", "BEFORE INSERT", "NEW", true),
        ("insert_new", "AFTER INSERT", "NEW", false),
        ("delete", "BEFORE DELETE", "OLD", false),
        ("update_old", "BEFORE UPDATE", "OLD", false),
        ("update_new", "AFTER UPDATE", "NEW", false),
    ] {
        let row = if previous {
            format!(
                "SELECT * FROM native_call WHERE source={reference}.source AND position={reference}.position AND ordinal={reference}.ordinal"
            )
        } else {
            format!(
                "SELECT {reference}.provider AS provider,{reference}.dedup AS dedup,{reference}.message AS message,{reference}.at AS at"
            )
        };
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS native_history_call_{name} {event} ON native_call BEGIN
             INSERT INTO native_history_dirty SELECT at/{SLOT} FROM ({row}) WHERE true ON CONFLICT(slot) DO NOTHING;
             INSERT INTO native_history_dirty SELECT c.at/{SLOT} FROM ({row}) r JOIN native_call c ON c.provider=r.provider AND c.dedup=r.dedup WHERE true ON CONFLICT(slot) DO NOTHING;
             INSERT INTO native_history_dirty SELECT c.at/{SLOT} FROM ({row}) r JOIN native_call c ON c.provider=r.provider AND c.message=r.message WHERE true ON CONFLICT(slot) DO NOTHING;
             END;"
        ))?;
    }
    for (name, event, reference) in [
        ("insert", "AFTER INSERT", "NEW"),
        ("delete", "BEFORE DELETE", "OLD"),
        ("update_old", "BEFORE UPDATE", "OLD"),
        ("update_new", "AFTER UPDATE", "NEW"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS native_history_price_{name} {event} ON native_price BEGIN
             INSERT INTO native_history_dirty SELECT at/{SLOT} FROM native_call WHERE source={reference}.source AND position={reference}.position AND ordinal={reference}.ordinal ON CONFLICT(slot) DO NOTHING;
             END;"
        ))?;
    }
    // A file's ordering participates in choosing the winning Codex call and
    // the traversal order of every aggregate. Cursor-only updates don't.
    for (name, event, reference, condition) in [
        ("insert", "AFTER INSERT", "NEW", ""),
        ("delete", "BEFORE DELETE", "OLD", ""),
        (
            "update",
            "AFTER UPDATE OF source_order",
            "NEW",
            "WHEN OLD.source_order IS NOT NEW.source_order",
        ),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS native_history_file_{name} {event} ON native_file {condition} BEGIN
             INSERT INTO native_history_dirty SELECT at/{SLOT} FROM native_call WHERE source={reference}.source ON CONFLICT(slot) DO NOTHING;
             INSERT INTO native_history_dirty SELECT c.at/{SLOT} FROM native_call r JOIN native_call c ON c.provider=r.provider AND c.dedup=r.dedup WHERE r.source={reference}.source ON CONFLICT(slot) DO NOTHING;
             END;"
        ))?;
    }
    Ok(())
}

fn aggregate(filter: &str) -> String {
    format!(
        "SELECT n.at/{SLOT} AS slot,n.provider,p.model,
         COALESCE(SUM(CASE WHEN p.cost IS NOT NULL THEN p.tokens ELSE 0 END),0) AS tokens,
         kuvo_wire_sum(p.cost ORDER BY nf.source_order,n.position,n.ordinal) AS cost,
         MAX(p.unknown) AS unknown,MAX(p.fallback) AS fallback,
         MIN(nf.source_order||char(1)||printf('%016x%08x',n.position,n.ordinal)) AS traversal
         FROM native_call n JOIN native_file nf ON nf.source=n.source
         JOIN native_price p ON p.source=n.source AND p.position=n.position AND p.ordinal=n.ordinal
         WHERE {filter} AND p.model IS NOT NULL AND ({CANONICAL})
         GROUP BY n.provider,n.at/{SLOT},p.model"
    )
}

/// Full slots are cached; the moving cutoff may bisect the oldest slot, so
/// that slot is always queried exactly as before. Use one transaction so a
/// failed refresh cannot clear any pending invalidations.
pub(super) fn refresh(db: &Connection, cutoff: i64) -> Result<()> {
    let start = cutoff / SLOT;
    let tx = db.unchecked_transaction()?;
    let prior: Option<i64> = tx
        .query_row("SELECT start FROM native_history_coverage", [], |r| {
            r.get(0)
        })
        .optional()?;
    if prior.is_none_or(|prior| prior > start) {
        tx.execute("DELETE FROM native_history_slot", [])?;
        tx.execute(
            &format!("INSERT INTO native_history_slot {}", aggregate("n.at>=?")),
            [bounds(start).0],
        )?;
        tx.execute("DELETE FROM native_history_dirty", [])?;
    } else {
        let dirty = {
            let mut q = tx.prepare("SELECT slot FROM native_history_dirty")?;
            q.query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut remove = tx.prepare("DELETE FROM native_history_slot WHERE slot=?")?;
        let mut insert = tx.prepare(&format!(
            "INSERT INTO native_history_slot {}",
            aggregate("n.at>=? AND n.at<?")
        ))?;
        if !dirty.is_empty() {
            for slot in dirty.into_iter().filter(|slot| *slot >= start) {
                remove.execute([slot])?;
                let (from, until) = bounds(slot);
                insert.execute(params![from, until])?;
            }
            tx.execute("DELETE FROM native_history_dirty", [])?;
        }
    }
    if prior != Some(start) {
        tx.execute("DELETE FROM native_history_slot WHERE slot<?", [start])?;
        tx.execute("DELETE FROM native_history_coverage", [])?;
        tx.execute("INSERT INTO native_history_coverage VALUES(?)", [start])?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn query() -> String {
    format!(
        "SELECT provider,slot*{SLOT},model,tokens,cost,unknown,fallback FROM (
           SELECT * FROM native_history_slot WHERE slot>?
           UNION ALL {}
         ) ORDER BY provider,traversal,slot,model",
        aggregate("n.at>=? AND n.at<?")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, time::Instant};

    #[test]
    fn changed_calls_match_full_history_at_mini_size() {
        let home = tempfile::tempdir().unwrap();
        let db = Connection::open(home.path().join("usage.sqlite")).unwrap();
        super::super::super::native_index::schema(&db).unwrap();
        super::super::schema(&db).unwrap();
        let start = 1_700_000_000_000i64 / SLOT * SLOT;
        let tx = db.unchecked_transaction().unwrap();
        tx.execute_batch("INSERT INTO native_file VALUES('a','root','codex','codex',0,NULL,'',0,'a'); INSERT INTO native_file VALUES('b','root','codex','codex',0,NULL,'',0,'b');").unwrap();
        tx.execute("WITH RECURSIVE calls(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM calls WHERE i<359385)
            INSERT INTO native_call SELECT 'a',i,0,'codex','codex',0,printf('%d',i),NULL,0,100,0,NULL,?+i*8400,printf('%0500d',i),1 FROM calls", [start]).unwrap();
        tx.execute_batch("INSERT INTO native_price SELECT source,position,ordinal,'model',100,0.001,0,NULL FROM native_call;
            INSERT INTO native_call SELECT 'b',position,ordinal,provider,kind,managed,dedup,message,sidechain,processed,speed,native_session,at+900000,body,revision FROM native_call WHERE position%100=0;
            INSERT INTO native_price SELECT source,position,ordinal,'model',200,0.002,0,NULL FROM native_call WHERE source='b';").unwrap();
        tx.commit().unwrap();
        let full = format!(
            "SELECT provider,slot*{SLOT},model,tokens,cost,unknown,fallback FROM ({}) ORDER BY provider,traversal",
            aggregate("n.at>=?")
        );
        let collect = |sql: &str, args: &[i64]| {
            let mut q = db.prepare(sql).unwrap();
            q.query_map(rusqlite::params_from_iter(args), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };
        let steps = |sql: &str, args: &[i64]| {
            let mut q = db.prepare(sql).unwrap();
            {
                let mut rows = q.query(rusqlite::params_from_iter(args)).unwrap();
                while rows.next().unwrap().is_some() {}
            }
            q.get_status(rusqlite::StatementStatus::VmStep)
        };
        let cutoff = start + 1234;
        refresh(&db, cutoff).unwrap();
        let args = [cutoff / SLOT, cutoff, (cutoff / SLOT + 1) * SLOT];
        assert_eq!(collect(&query(), &args), collect(&full, &[cutoff]));
        db.execute_batch("DELETE FROM native_call WHERE source='a' AND position=359300;
            UPDATE native_price SET tokens=333,cost=0.003 WHERE source='a' AND position=359301;
            INSERT INTO native_call SELECT source,359386,ordinal,provider,kind,managed,'new',message,sidechain,processed,speed,native_session,at,body,revision FROM native_call WHERE source='a' AND position=359385;
            INSERT INTO native_price VALUES('a',359386,0,'model',100,0.001,0,NULL);").unwrap();
        let before = Instant::now();
        let expected = collect(&full, &[cutoff]);
        let full_time = before.elapsed();
        let after = Instant::now();
        let changes = db.total_changes();
        refresh(&db, cutoff).unwrap();
        assert!(db.total_changes() - changes < 20, "a few changed slots must not rewrite the retained history");
        let actual = collect(&query(), &args);
        eprintln!(
            "359k calls: full {:?}, incremental {:?}",
            full_time,
            after.elapsed()
        );
        assert_eq!(actual, expected);
        assert!(steps(&query(), &args) < steps(&full, &[cutoff]) / 20);
        db.execute(
            "UPDATE native_file SET source_order='0' WHERE source='b'",
            [],
        )
        .unwrap();
        refresh(&db, cutoff).unwrap();
        assert_eq!(collect(&query(), &args), collect(&full, &[cutoff]));
    }
    #[test]
    fn usage_restores_a_displaced_sidechain_after_replacement_and_restart() {
        use super::super::own;
        const DAY: i64 = 86_400_000;
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("usage.sqlite");
        let open = || {
            let db = Connection::open(&file).unwrap();
            super::super::super::native_index::schema(&db).unwrap();
            super::super::schema(&db).unwrap();
            db
        };
        let db = open();
        let start = 1_700_000_000_000i64 / SLOT * SLOT;
        db.execute_batch(
            "INSERT INTO native_root VALUES('root','claude','claude',NULL,1,'place');
             INSERT INTO native_file VALUES('a','root','claude','claude',0,NULL,'',0,'a');
             INSERT INTO native_file VALUES('b','root','claude','claude',0,NULL,'',0,'b');",
        )
        .unwrap();
        // Two calls with different dedup IDs but the same message: the parent
        // beats the copied sidechain even in another slot.
        db.execute("INSERT INTO native_call VALUES('a',1,0,'claude','claude',0,'parent','message',0,100,0,NULL,?,'{}',1)", [start+SLOT]).unwrap();
        db.execute("INSERT INTO native_call VALUES('b',1,0,'claude','claude',0,'copy','message',1,200,0,NULL,?,'{}',1)", [start+2*SLOT]).unwrap();
        db.execute_batch(
            "INSERT INTO native_price VALUES('a',1,0,'model',100,1.0,0,NULL);
            INSERT INTO native_price VALUES('b',1,0,'model',200,2.0,0,NULL);",
        )
        .unwrap();
        let accounts = |db: &Connection, cutoff| {
            own(db, cutoff + 35 * DAY, &Default::default())
                .unwrap()
                .remove(0)
                .slots
                .used
        };
        assert_eq!(
            accounts(&db, start),
            BTreeMap::from([(start + SLOT, BTreeMap::from([("model".into(), (100, 1.0))]))])
        );
        // An older writer can change the inputs without opening this release's
        // derived cache. Triggers must still record the old and new identities.
        drop(db);
        let old = Connection::open(&file).unwrap();
        old.execute("INSERT OR REPLACE INTO native_call VALUES('a',1,0,'claude','claude',0,'other','other',0,100,0,NULL,?,'{}',2)", [start+3*SLOT]).unwrap();
        drop(old);
        let db = open();
        assert_eq!(
            accounts(&db, start),
            BTreeMap::from([
                (
                    start + 2 * SLOT,
                    BTreeMap::from([("model".into(), (200, 2.0))])
                ),
                (
                    start + 3 * SLOT,
                    BTreeMap::from([("model".into(), (100, 1.0))])
                ),
            ])
        );
        assert_eq!(
            accounts(&db, start + 2 * SLOT + 1),
            BTreeMap::from([(
                start + 3 * SLOT,
                BTreeMap::from([("model".into(), (100, 1.0))])
            )])
        );
        // Clock moves backwards: a previously expired slot is derived again.
        assert_eq!(accounts(&db, start).len(), 2);
    }
}
