//! COMPAT(2027-03-11): Insights' quarter-hour rollups (#5599), shared by the box's Insights and a backup's restore:
//! records older than 40 days are folded into 15-minute totals, each kept with what every view
//! groups or filters by, and the keys of the records folded are kept, so none comes back as a
//! record and counts twice (`superseded`: a turn's record its calls' records were counted in place
//! of, which hides nothing). Both tables are new to `insights-2.sqlite`, made beside the format's
//! schema rather than as a step of it: an older box opens the file as before and never reads them.
//! Goes when supported upgrades, restores and rollbacks no longer need the old records.
use rusqlite::{Connection, functions::FunctionFlags};
use sha2::{Digest, Sha256};

/// A rollup's span. Every time zone's days start on a quarter hour, so a day in any of them is a
/// run of whole rollups.
pub const BUCKET: i64 = 15 * 60_000;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS insight_rollup (
 at INTEGER NOT NULL, last INTEGER NOT NULL, session TEXT NOT NULL, computer TEXT NOT NULL,
 bot TEXT, bot_name TEXT, title TEXT, provider TEXT NOT NULL, account TEXT, model TEXT, agent TEXT,
 human INTEGER NOT NULL, skills TEXT NOT NULL, root TEXT, bot_own INTEGER,
 n INTEGER NOT NULL, unpriced INTEGER NOT NULL, partial INTEGER NOT NULL,
 cost REAL, tokens INTEGER, input INTEGER, cache_read INTEGER, cache_write INTEGER, output INTEGER, processed INTEGER
);
CREATE INDEX IF NOT EXISTS insight_rollup_time ON insight_rollup(at, session);
CREATE INDEX IF NOT EXISTS insight_rollup_session ON insight_rollup(session, at);
CREATE TABLE IF NOT EXISTS insight_folded (h INTEGER PRIMARY KEY, at INTEGER NOT NULL, superseded INTEGER NOT NULL);";

/// The tables, in `schema` (`main`, or an attached database).
pub fn schema_in(db: &Connection, schema: &str) -> rusqlite::Result<()> {
    // (An index is named in its database, and made on a table of the same one.)
    db.execute_batch(&SCHEMA.replace("EXISTS insight_", &format!("EXISTS {schema}.insight_")))
}

/// A record's key as it's kept once folded: the first 8 bytes of its SHA-256.
pub fn key_hash(key: &str) -> i64 {
    let digest = Sha256::digest(key.as_bytes());
    i64::from_be_bytes(digest[..8].try_into().expect("8 bytes"))
}

/// `insight_key_hash(key)` in SQL, as `key_hash`.
pub fn register_key_hash(db: &Connection) -> rusqlite::Result<()> {
    db.create_scalar_function(
        "insight_key_hash",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|key| key_hash(&key))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sql_hash_is_the_same_as_the_box_keeps() {
        let db = Connection::open_in_memory().unwrap();
        register_key_hash(&db).unwrap();
        let sql: i64 = db
            .query_row("SELECT insight_key_hash('a key')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sql, key_hash("a key"));
        db.execute("ATTACH ':memory:' AS archived", []).unwrap();
        schema_in(&db, "archived").unwrap();
        schema_in(&db, "main").unwrap();
        let tables: i64 = db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM archived.sqlite_master WHERE type='table')+(SELECT COUNT(*) FROM main.sqlite_master WHERE type='table')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 4);
    }
}
