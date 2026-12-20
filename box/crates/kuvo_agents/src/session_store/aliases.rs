//! Routine delivery aliases are a projection of transcript positions. A message ID
//! can be repeated or missing in imported histories, and several rows can carry
//! the same alias. Only the position identifies the row a trigger must replace.

use rusqlite::{Connection, Result, TransactionBehavior, types::ValueRef};

pub(super) fn ready(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master
         WHERE type='index' AND name='message_alias_position' AND tbl_name='message_alias')",
        [],
        |row| row.get(0),
    )
}

// Use only built-in SQLite functions. These triggers also run in older writers
// with trusted_schema disabled. INSERT OR REPLACE need not fire a delete trigger.
fn triggers(db: &Connection, table: &str) -> Result<()> {
    let insert = format!(
        "INSERT INTO {table}(alias,message,position)
         SELECT DISTINCT a.value, NEW.id, NEW.position
         FROM json_each(CASE WHEN json_valid(NEW.body) THEN NEW.body END,
                        '$.metadata.kuvo.routineAliases') a
         WHERE a.type='text';"
    );
    db.execute_batch(&format!(
        "CREATE TRIGGER {table}_insert AFTER INSERT ON message BEGIN
           DELETE FROM {table} WHERE position=NEW.position;
           {insert}
         END;
         CREATE TRIGGER {table}_update AFTER UPDATE ON message
         WHEN OLD.position IS NOT NEW.position OR OLD.id IS NOT NEW.id OR OLD.body IS NOT NEW.body BEGIN
           DELETE FROM {table} WHERE position IN (OLD.position, NEW.position);
           {insert}
         END;
         CREATE TRIGGER {table}_delete AFTER DELETE ON message BEGIN
           DELETE FROM {table} WHERE position=OLD.position;
         END;"
    ))
}

// Read and decode at most one page per writer open, on the calling file
// worker. Even a large message is parsed before acquiring the WAL writer lock.
const PAGE: usize = 128;

pub(super) fn advance(db: &mut Connection) -> Result<()> {
    let read = db.transaction()?;
    if ready(&read)? {
        return Ok(());
    }
    let version: i64 = read.query_row("PRAGMA data_version", [], |row| row.get(0))?;
    let building: bool = read.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='message_alias_build')",
        [],
        |row| row.get(0),
    )?;
    // Appends are covered by triggers. Never chase a growing tail.
    let (start, end) = if building {
        read.query_row("SELECT next, last FROM message_alias_progress", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?
    } else {
        let last: Option<i64> =
            read.query_row("SELECT MAX(position) FROM message", [], |r| r.get(0))?;
        (i64::MIN, last.unwrap_or(i64::MIN))
    };
    let mut aliases = Vec::new();
    let mut next = None;
    {
        let mut query = read.prepare(
            "SELECT position, id, body FROM message WHERE position BETWEEN ?1 AND ?2 ORDER BY position LIMIT ?3"
        )?;
        let mut rows = query.query((start, end, PAGE + 1))?;
        let mut extract = read.prepare(
            "SELECT DISTINCT value FROM json_each(CASE WHEN json_valid(?1) THEN ?1 END,
               '$.metadata.kuvo.routineAliases') WHERE type='text'",
        )?;
        let mut count = 0;
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            let position: i64 = row.get(0)?;
            if count == PAGE || bytes >= 1024 * 1024 {
                next = Some(position);
                break;
            }
            count += 1;
            let body = row.get_ref(2)?;
            if let ValueRef::Text(raw) | ValueRef::Blob(raw) = body {
                bytes += raw.len();
            }
            let mut values = extract.query([rusqlite::types::ToSqlOutput::Borrowed(body)])?;
            while let Some(value) = values.next()? {
                aliases.push((
                    value.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    position,
                ));
            }
        }
    }
    read.commit()?;

    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Another connection changed the source or advanced the build. Discard
    // this page. The next open resumes from the last committed cursor.
    if tx.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))? != version {
        return Ok(());
    }
    if !building {
        // Make older readers use bodies too. A rollback writer can reinstall
        // its own index while ours is staged, so retire it again at publication.
        retire(&tx)?;
        tx.execute_batch(
            "CREATE TABLE message_alias_build(
                alias TEXT NOT NULL, message TEXT, position INTEGER NOT NULL,
                PRIMARY KEY(alias,position)
             ) WITHOUT ROWID;
             CREATE INDEX message_alias_position ON message_alias_build(position);
             CREATE TABLE message_alias_progress(next INTEGER NOT NULL, last INTEGER NOT NULL);",
        )?;
    }
    {
        let mut insert = tx.prepare(
            "INSERT OR IGNORE INTO message_alias_build(alias,message,position) VALUES(?1,?2,?3)",
        )?;
        for alias in aliases {
            insert.execute(alias)?;
        }
    }
    if let Some(next) = next {
        // The triggers cover edits on either side of the cursor between pages.
        if !building {
            triggers(&tx, "message_alias_build")?;
        }
        tx.execute("DELETE FROM message_alias_progress", [])?;
        tx.execute(
            "INSERT INTO message_alias_progress VALUES(?1,?2)",
            [next, end],
        )?;
    } else {
        // Older versions detect the index by table name alone. Publish only
        // the complete copy, keeping the v1 message schema and lookup columns.
        if building {
            retire(&tx)?;
        }
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS message_alias_build_insert;
             DROP TRIGGER IF EXISTS message_alias_build_update;
             DROP TRIGGER IF EXISTS message_alias_build_delete;
             DROP TABLE message_alias_progress;
             ALTER TABLE message_alias_build RENAME TO message_alias;",
        )?;
        triggers(&tx, "message_alias")?;
    }
    tx.commit()
}

fn retire(db: &Connection) -> Result<()> {
    db.execute_batch(
        "DROP TRIGGER IF EXISTS message_alias_insert;
         DROP TRIGGER IF EXISTS message_alias_update;
         DROP TRIGGER IF EXISTS message_alias_delete;
         DROP TABLE IF EXISTS message_alias;",
    )
}
