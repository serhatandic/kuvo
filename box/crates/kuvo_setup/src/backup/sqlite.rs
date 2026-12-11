//! Database snapshots and recovery run against private copies.
use std::{collections::BTreeSet, fs::File, io::Write, path::Path, time::Duration};

use kuvo_store::sqlite::{open_for_move, open_index};
use serde_json::Value;

use super::{Error, Result};

const BUSY: Duration = Duration::from_secs(5);

pub(super) fn snapshot(path: &Path, copy: &Path) -> Result<()> {
    let connection = open_index(path, BUSY)?;
    let copy = copy.to_str().ok_or(Error::Message(
        "Could not take a consistent database snapshot.",
    ))?;
    connection
        .execute("VACUUM INTO ?1", [copy])
        .map_err(|_| Error::Message("Could not take a consistent database snapshot."))?;
    Ok(())
}

/// Materialize the portable private-engine schema with only Kuvo's current
/// history. The shared native database is opened read-only and never copied.
/// Tables unrelated to history (including credentials, accounts, caches,
/// permissions, and native automations) retain their schema but no rows.
pub(super) fn snapshot_native_engine(
    path: &Path,
    copy: &Path,
    owned: &BTreeSet<String>,
) -> Result<()> {
    let capture = || -> Result<()> {
        use rusqlite::{Connection, OpenFlags};
        // The maker's source is a separate read-only attached database in one
        // read transaction. Only selected data ever enters the scratch file.
        let mut out = Connection::open_with_flags(copy,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI)?;
        out.busy_timeout(BUSY)?;
        out.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=OFF; PRAGMA secure_delete=ON;")?;
        let conventional = kuvo_os::platform::windows_conventional_path(path);
        let mut source = reqwest::Url::from_file_path(conventional.as_deref().unwrap_or(path))
            .map_err(|_| Error::Message("Invalid OpenCode database path."))?;
        source.query_pairs_mut().append_pair("mode", "ro");
        out.execute("ATTACH DATABASE ?1 AS native", [source.as_str()])?;
        let tx = out.transaction()?;

        // These are the two tested v2 schema families. Refuse an unknown
        // schema rather than silently lose history or include a new store.
        const KNOWN: &[&str] = &[
            "account", "account_state", "automation", "blob", "blob_ref", "blob_v2",
            "control_account", "credential", "event", "event_sequence", "instruction_blob",
            "instruction_entry", "instruction_state", "job", "kv", "machine", "migration",
            "permission", "project", "project_directory", "schedule", "session_inbox",
            "session_message", "session_part", "session_v2", "space", "workspace", "worktree",
        ];
        let schema = tx.prepare(
            "SELECT type, name, tbl_name, sql FROM native.sqlite_schema
             WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
             ORDER BY CASE WHEN type='table' THEN 0 ELSE 1 END, name"
        )?.query_map([], |row| Ok((
            row.get::<_, String>(0)?, row.get::<_, String>(1)?,
            row.get::<_, String>(2)?, row.get::<_, String>(3)?,
        )))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut tables = BTreeSet::new();
        for (kind, name, table, sql) in schema {
            let prefix = sql.trim_start().to_ascii_lowercase();
            if !KNOWN.contains(&table.as_str())
                || !(kind == "table" && name == table && prefix.starts_with("create table ")
                    || kind == "index" && (prefix.starts_with("create index ") || prefix.starts_with("create unique index ")))
                || sql.contains(';')
            {
                return Err(Error::Message("Unsupported OpenCode backup schema."));
            }
            tx.execute(&sql, [])?;
            if kind == "table" { tables.insert(name); }
        }
        if !["migration", "project", "session_v2", "session_message", "session_part",
            "blob", "blob_ref"].iter().all(|name| tables.contains(*name))
        {
            return Err(Error::Message("Unsupported OpenCode backup schema."));
        }

        // Row-bearing tables are intentionally checked separately from the
        // schema allowlist. Unknown fields might introduce secrets or require
        // additional dependency rows; neither belongs in a guessed backup.
        fn columns(db: &rusqlite::Connection, table: &str, expected: &str) -> Result<()> {
            let actual = db.prepare("SELECT name FROM pragma_table_info(?1, 'native')")?
                .query_map([table], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<BTreeSet<_>>>()?;
            if actual.iter().map(String::as_str).collect::<BTreeSet<_>>()
                != expected.split_whitespace().collect::<BTreeSet<_>>() {
                return Err(Error::Message("Unsupported OpenCode conversation columns."));
            }
            Ok(())
        }
        for (table, fields) in [
            ("session_v2", "id project_id workspace_id parent_id fork_session_id fork_boundary slug directory path title version share_url summary_additions summary_deletions summary_files summary_diffs metadata cost tokens_input tokens_output tokens_reasoning tokens_cache_read tokens_cache_write revert permission agent model time_created time_updated time_busy time_idle time_viewed idle_outcome time_compacting time_archived time_suspended resume_attempts"),
            ("session_message", "id session_id type seq time_created time_updated data"),
            ("session_part", "message_id session_id ordinal type call_id time_created time_updated data"),
            ("blob_ref", "session_id message_id hash seq"),
            ("blob", "hash mime bytes width height data time_created"),
            ("instruction_entry", "session_id key value removed time_created time_updated"),
            ("instruction_state", "session_id epoch_start through_seq initial_values current_values"),
            ("instruction_blob", "hash value"),
        ] {
            if tables.contains(table) { columns(&tx, table, fields)?; }
        }

        tx.execute_batch("CREATE TEMP TABLE own(id TEXT PRIMARY KEY);")?;
        {
            let mut insert = tx.prepare("INSERT INTO own VALUES (?1)")?;
            for id in owned { insert.execute([id])?; }
        }
        // A terminal can independently fork or create a child of a Kuvo
        // session. Parent links do not confer ownership: only saved IDs do.
        tx.execute_batch(
            "INSERT INTO main.migration SELECT id,time_completed FROM native.migration;
             INSERT INTO main.project
               (id,worktree,vcs,name,time_created,time_updated,time_initialized,time_active,time_archived,sandboxes)
               SELECT id,worktree,vcs,name,time_created,time_updated,time_initialized,time_active,time_archived,'[]'
               FROM native.project WHERE id IN
                 (SELECT project_id FROM native.session_v2 WHERE id IN (SELECT id FROM own));
             INSERT INTO main.session_v2
               SELECT * FROM native.session_v2 WHERE id IN (SELECT id FROM own);
             UPDATE main.session_v2 SET permission=NULL, share_url=NULL, workspace_id=NULL,
               time_busy=CASE WHEN time_idle IS NOT NULL THEN min(time_busy,time_idle) ELSE NULL END,
               time_compacting=NULL,time_suspended=NULL;
             UPDATE main.session_v2 SET parent_id=NULL WHERE parent_id NOT IN (SELECT id FROM main.session_v2);
             UPDATE main.session_v2 SET fork_session_id=NULL,fork_boundary=NULL
               WHERE fork_session_id NOT IN (SELECT id FROM main.session_v2);
             INSERT INTO main.session_message
               SELECT * FROM native.session_message WHERE session_id IN (SELECT id FROM main.session_v2);
             INSERT INTO main.session_part
               SELECT * FROM native.session_part WHERE session_id IN (SELECT id FROM main.session_v2);
             INSERT INTO main.blob_ref
               SELECT * FROM native.blob_ref WHERE session_id IN (SELECT id FROM main.session_v2);
             INSERT INTO main.blob
               SELECT * FROM native.blob WHERE hash IN (SELECT hash FROM main.blob_ref);"
        )?;
        // The new global blob API stores its bytes outside SQLite. It is not
        // the inline media used by session exports. Do not silently claim a
        // complete backup where an owned session references these files.
        if tables.contains("blob_v2") && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM native.blob_v2 WHERE session_id IN (SELECT id FROM main.session_v2))",
            [], |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::Message("OpenCode has conversation files that cannot yet be included in this backup."));
        }
        if tables.contains("event_sequence") {
            tx.execute_batch("INSERT INTO main.event_sequence (aggregate_id,seq,owner_id)
                SELECT aggregate_id,seq,NULL FROM native.event_sequence
                WHERE aggregate_id IN (SELECT id FROM main.session_v2);")?;
        }
        for (table, fields) in [
            ("project_directory", "project_id,directory,type,strategy,time_created"),
            ("worktree", "project_id,directory,strategy,time_created"),
        ] {
            if tables.contains(table) {
                tx.execute_batch(&format!("INSERT INTO main.{table} ({fields})
                    SELECT {fields} FROM native.{table} AS folder WHERE EXISTS
                      (SELECT 1 FROM main.session_v2 AS session
                       WHERE session.project_id=folder.project_id AND session.directory=folder.directory);"))?;
            }
        }
        if tables.contains("instruction_entry") {
            tx.execute_batch("INSERT INTO main.instruction_entry SELECT * FROM native.instruction_entry
                WHERE session_id IN (SELECT id FROM main.session_v2);")?;
        }
        if tables.contains("instruction_state") && tables.contains("instruction_blob") {
            tx.execute_batch(
                "INSERT INTO main.instruction_state SELECT * FROM native.instruction_state
                   WHERE session_id IN (SELECT id FROM main.session_v2);
                 INSERT INTO main.instruction_blob SELECT * FROM native.instruction_blob WHERE hash IN
                   (SELECT values_.value FROM main.instruction_state, json_each(initial_values) AS values_
                    UNION
                    SELECT values_.value FROM main.instruction_state, json_each(current_values) AS values_);"
            )?;
        }
        if tx.prepare("PRAGMA main.foreign_key_check")?.exists([])? {
            return Err(Error::Message("OpenCode's saved conversation references are incomplete."));
        }
        tx.commit()?;
        Ok(())
    };
    // SQLite diagnostic text may contain part of the maker's history or schema.
    capture().map_err(|error| match error {
        // Fixed diagnostic messages are safe to preserve.
        Error::Message(_) => error,
        _ => Error::Message("Could not take a scoped OpenCode conversation backup."),
    })
}

pub(super) fn scrub_engine(path: &Path, restoring: bool, moved: &[String]) -> Result<()> {
    let scrub = || -> Result<()> {
        let mut db = open_for_move(path, BUSY)?;
        db.execute_batch("PRAGMA secure_delete=ON; PRAGMA foreign_keys=ON;")?;
        let tx = db.transaction()?;
        let tables = tables(&tx)?;
        for name in &tables {
            if name.split('_').any(|part| {
                matches!(
                    part.to_ascii_lowercase().as_str(),
                    "auth"
                        | "credential"
                        | "credentials"
                        | "oauth"
                        | "token"
                        | "tokens"
                        | "permission"
                        | "permissions"
                        | "grant"
                        | "grants"
                ) || (restoring && part.eq_ignore_ascii_case("inbox"))
            }) {
                tx.execute(&format!("DELETE FROM {}", quote(name)), [])?;
            }
        }
        if !moved.is_empty() {
            for name in ["session", "session_v2"] {
                if tables.iter().any(|found| found == name) {
                    let mut delete = tx.prepare(&format!("DELETE FROM {name} WHERE id = ?1"))?;
                    for id in moved {
                        delete.execute([id])?;
                    }
                }
            }
            // Native IDs in v2 may have independent aggregate and instruction
            // data. A fenced conversation must not survive in those stores.
            let has = |table: &str, field: &str| -> rusqlite::Result<bool> {
                tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                    [table, field], |row| row.get(0))
            };
            for (table, field) in [
                ("event_sequence", "aggregate_id"), ("event", "aggregate_id"),
                ("instruction_entry", "session_id"), ("instruction_state", "session_id"),
                ("session_message", "session_id"), ("session_part", "session_id"),
                ("blob_ref", "session_id"), ("blob_v2", "session_id"),
            ] {
                if has(table, field)? {
                    let mut delete = tx.prepare(&format!("DELETE FROM {table} WHERE {field} = ?1"))?;
                    for id in moved { delete.execute([id])?; }
                }
            }
            if has("session_v2", "parent_id")? {
                tx.execute("UPDATE session_v2 SET parent_id=NULL WHERE parent_id NOT IN (SELECT id FROM session_v2)", [])?;
            }
            if has("blob", "hash")? && has("blob_ref", "hash")? {
                tx.execute("DELETE FROM blob WHERE hash NOT IN (SELECT hash FROM blob_ref)", [])?;
            }
            if has("instruction_blob", "hash")? && has("instruction_state", "initial_values")?
                && has("instruction_state", "current_values")? {
                tx.execute("DELETE FROM instruction_blob WHERE hash NOT IN (
                    SELECT value FROM instruction_state,json_each(initial_values)
                    UNION SELECT value FROM instruction_state,json_each(current_values))", [])?;
            }
        }
        tx.commit()?;
        db.execute_batch("VACUUM;")?;
        Ok(())
    };
    scrub().map_err(|_| Error::Message("Could not reconcile the engine database."))
}

pub(super) fn transcript(path: &Path, copy: &Path) -> Result<()> {
    let db = kuvo_store::sqlite::open_agent_index(path, Duration::from_secs(1))?;
    let mut query =
        db.prepare("SELECT body FROM message WHERE body IS NOT NULL ORDER BY position")?;
    let mut rows = query.query([])?;
    let mut output = File::create_new(copy)?;
    output.write_all(b"[")?;
    let mut first = true;
    while let Some(row) = rows.next()? {
        let row: String = row.get(0)?;
        let value: Value = serde_json::from_str(&row)?;
        if !first {
            output.write_all(b",")?;
        }
        first = false;
        serde_json::to_writer(&mut output, &value)?;
    }
    output.write_all(b"]")?;
    Ok(())
}

pub(super) fn prepare_bootstrap(path: &Path) -> bool {
    let check = || -> Result<bool> {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut side = path.as_os_str().to_owned();
            side.push(suffix);
            if super::inventory::stat(Path::new(&side))?.is_some_and(|meta| !meta.is_file()) {
                return Ok(false);
            }
        }
        let db = open_for_move(path, BUSY)?;
        let names = tables(&db)?;
        if !names
            .iter()
            .any(|table| matches!(table.as_str(), "session" | "session_v2"))
            || db.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))? != "ok"
        {
            return Ok(false);
        }
        for name in names {
            if matches!(
                name.as_str(),
                "migration" | "__drizzle_migrations" | "sqlite_sequence"
            ) {
                continue;
            }
            let query = format!("SELECT EXISTS (SELECT 1 FROM {} LIMIT 1)", quote(&name));
            if db.query_row(&query, [], |row| row.get::<_, bool>(0))? {
                return Ok(false);
            }
        }
        Ok(db.query_row("PRAGMA journal_mode=DELETE", [], |row| {
            row.get::<_, String>(0)
        })? == "delete")
    };
    check().unwrap_or(false)
}

fn tables(db: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
    db.prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")?
        .query_map([], |row| row.get(0))?
        .collect()
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(super) fn rewrite_attachments(
    path: &Path,
    addresses: &mut super::attachments::Addresses,
    unavailable: &mut Vec<super::recovery::Unavailable>,
) -> Result<()> {
    use super::attachments::Format;
    use rusqlite::{OptionalExtension, TransactionBehavior, params};

    fn columns(db: &rusqlite::Connection, table: &str) -> Result<Vec<String>> {
        Ok(db
            .prepare("SELECT name FROM pragma_table_info(?1)")?
            .query_map([table], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    fn has(columns: &[String], names: &[&str]) -> bool {
        names
            .iter()
            .all(|name| columns.iter().any(|column| column == name))
    }

    let mut db = open_for_move(path, BUSY)?;
    db.execute_batch("PRAGMA synchronous=FULL;")?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let message_columns = columns(&tx, "message")?;
    for table in ["part", "session_message"] {
        let fields = columns(&tx, table)?;
        if !has(&fields, &["id", "data"]) {
            continue;
        }
        let parent = table == "part"
            && has(&fields, &["message_id"])
            && has(&message_columns, &["id", "data"]);
        let parent_id = if parent { "message_id" } else { "NULL" };
        let mut read = tx.prepare(&format!(
            "SELECT id, data, {parent_id} FROM {table} WHERE id > ?1 ORDER BY id LIMIT 128"
        ))?;
        let mut update = tx.prepare(&format!("UPDATE {table} SET data = ?1 WHERE id = ?2"))?;
        let mut after = String::new();
        loop {
            let rows = read
                .query_map([&after], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if rows.is_empty() {
                break;
            }
            for (id, data, parent_id) in rows {
                after = id;
                let Ok(mut value) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                let info = if let Some(parent_id) = &parent_id
                    && value.get("type").and_then(Value::as_str) == Some("text")
                {
                    tx.query_row(
                        "SELECT data FROM message WHERE id = ?1",
                        [parent_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                    .and_then(|data| serde_json::from_str::<Value>(&data).ok())
                    .filter(|info| info.get("role").and_then(Value::as_str) == Some("user"))
                } else {
                    None
                };
                if let (Some(info), Some(parent_id)) = (info, parent_id) {
                    let mut envelope = serde_json::json!({ "info": info, "parts": [value] });
                    if addresses.rewrite(&mut envelope, Format::Transcript, unavailable)? {
                        if envelope["info"] != info {
                            tx.execute(
                                "UPDATE message SET data = ?1 WHERE id = ?2",
                                params![serde_json::to_string(&envelope["info"])?, parent_id],
                            )?;
                        }
                        update.execute(params![
                            serde_json::to_string(&envelope["parts"][0])?,
                            &after
                        ])?;
                    }
                } else {
                    let format = if table == "part" {
                        Format::Part
                    } else {
                        Format::Transcript
                    };
                    if addresses.rewrite(&mut value, format, unavailable)? {
                        update.execute(params![serde_json::to_string(&value)?, &after])?;
                    }
                }
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// COMPAT(2027-03-11): The Insights index from before #5574 copied whole to its new path (`to`), as the box moves it.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub(super) fn copy_insights(older: &Path, to: &Path) -> Result<()> {
    let partial = to.with_extension("sqlite.partial");
    let _ = std::fs::remove_file(&partial);
    let db = open_for_move(older, BUSY)?;
    let target = partial
        .to_str()
        .ok_or(Error::Message("Invalid Insights path."))?;
    db.execute("VACUUM INTO ?1", [target])?;
    drop(db);
    // (Written to be synced: Windows syncs only a file opened for writing.)
    std::fs::OpenOptions::new().write(true).open(&partial)?.sync_all()?;
    std::fs::rename(&partial, to)?;
    kuvo_store::files::sync_parent(to)?;
    Ok(())
}

pub(super) fn merge_insights(
    target: Option<&Path>,
    archived: &Path,
    scope: &super::recovery::InsightOrigins,
) -> Result<()> {
    use rusqlite::{OptionalExtension, TransactionBehavior, params};
    let path = target.unwrap_or(archived);
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        if super::inventory::stat(Path::new(&side))?.is_some_and(|info| !info.is_file()) {
            return Err(Error::Message("Insights index contains a link."));
        }
    }
    let mut db = open_for_move(path, BUSY)?;
    db.execute_batch("PRAGMA synchronous=FULL;")?;
    if target.is_some() {
        let archived = archived
            .to_str()
            .ok_or(Error::Message("Invalid Insights archive path."))?;
        db.execute("ATTACH DATABASE ?1 AS archived", [archived])?;
    }
    let schemas: &[&str] = if target.is_some() {
        &["main", "archived"]
    } else {
        &["main"]
    };
    for schema in schemas {
        let v = db.query_row(&format!("PRAGMA {schema}.user_version"), [], |row| {
            row.get::<_, u32>(0)
        })?;
        if !matches!(v, 0 | 1) {
            return Err(Error::Message("Unsupported Insights database"));
        }
    }
    kuvo_store::insight_rollup::register_key_hash(&db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Records older than 40 days are folded into rollups (#5599): the index's, and the backup's.
    let rollups = |schema: &str| -> rusqlite::Result<bool> {
        tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_master WHERE type='table' AND name='insight_rollup')"),
            [],
            |row| row.get(0),
        )
    };
    let sequence: Option<String> = tx
        .query_row(
            "SELECT body FROM main.state WHERE key = 'sequence'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let mut seq: u64 = serde_json::from_str(sequence.as_deref().unwrap_or("0"))?;
    if seq > 9_007_199_254_740_991 {
        return Err(Error::Message("Invalid Insights sequence"));
    }
    let origins = serde_json::to_string(&scope.accepted)?;
    if target.is_none() {
        tx.execute(
            "DELETE FROM event WHERE computer NOT IN (SELECT value FROM json_each(?1))",
            [&origins],
        )?;
        if rollups("main")? {
            tx.execute(
                "DELETE FROM insight_rollup WHERE computer NOT IN (SELECT value FROM json_each(?1))",
                [&origins],
            )?;
        }
        tx.commit()?;
        return Ok(());
    }
    kuvo_store::insight_rollup::schema_in(&tx, "main")?;
    let restored_rollups = rollups("archived")?;
    let before = seq;
    let recovered = tx.execute(r#"    WITH recovered AS MATERIALIZED (
      SELECT saved.*, ? + ROW_NUMBER() OVER (ORDER BY saved.at, saved.key) AS next,
        kept.computer = saved.computer AND json_extract(kept.body, '$.accountObserved') = 1 AS keep_account,
        kept.account AS prior_account
      FROM archived.event AS saved LEFT JOIN main.event AS kept ON kept.key = saved.key
      WHERE saved.computer IN (SELECT value FROM json_each(?))
        -- (Not one folded here, nor one hiding a record counted here in its place.)
        AND NOT EXISTS (SELECT 1 FROM main.insight_folded f WHERE f.h = insight_key_hash(saved.key)
          OR (f.h = insight_key_hash(saved.supersedes) AND f.superseded = 0))
        AND (kept.key IS NULL
          OR (saved.computer = kept.computer AND saved.partial < kept.partial)
          OR (saved.computer <> kept.computer AND (
            (kept.computer <> ? AND kept.computer NOT IN (SELECT value FROM json_each(?)))
            OR COALESCE(json_extract(saved.body, '$.attributed'), 0) > COALESCE(json_extract(kept.body, '$.attributed'), 0)
            OR (COALESCE(json_extract(saved.body, '$.attributed'), 0) = COALESCE(json_extract(kept.body, '$.attributed'), 0)
              AND (saved.received, saved.computer) < (kept.received, kept.computer))
          )))
    )
    INSERT OR REPLACE INTO main.event (
      key, seq, sender, received, at, session, computer, bot, bot_name, title,
      provider, account, model, agent, human, partial, cost, tokens, input, cache_read, cache_write, output,
      skills, body, supersedes, processed
    )
    SELECT key, next, sender, received, at, session, computer, bot, bot_name, title,
      provider, CASE WHEN keep_account THEN prior_account ELSE account END,
      model, agent, human, partial, cost, tokens, input, cache_read, cache_write, output, skills,
      CASE WHEN keep_account THEN json_set(body, '$.account', prior_account, '$.accountObserved', json('true')) ELSE body END,
      supersedes, processed FROM recovered
"#, params![seq, origins, scope.own, origins])?;
    seq += recovered as u64;
    let enriched = tx.execute(
        r#"    WITH accounts AS MATERIALIZED (
      SELECT kept.key, saved.account, ? + ROW_NUMBER() OVER (ORDER BY kept.at, kept.key) AS next
      FROM main.event AS kept JOIN archived.event AS saved USING (key)
      WHERE kept.computer = saved.computer AND saved.computer IN (SELECT value FROM json_each(?))
        AND saved.account IS NOT NULL AND json_extract(saved.body, '$.accountObserved') = 1
        AND COALESCE(json_extract(kept.body, '$.accountObserved'), 0) = 0
    )
    UPDATE main.event SET account = accounts.account, seq = accounts.next,
      body = json_set(event.body, '$.account', accounts.account, '$.accountObserved', json('true'))
    FROM accounts WHERE event.key = accounts.key
"#,
        params![seq, origins],
    )?;
    seq += enriched as u64;
    if restored_rollups {
        // The backup's rollups, for each quarter hour this index has none of: its own stand
        // otherwise (they hold the same records). Their records' keys come with them, and a record
        // here that they hold goes, whatever its quarter hour (a turn's record hidden by a call
        // folded there, say).
        tx.execute_batch(&format!(
            "CREATE TEMP TABLE taken AS SELECT DISTINCT at FROM archived.insight_rollup r
               WHERE NOT EXISTS (SELECT 1 FROM main.insight_rollup m WHERE m.at = r.at);
             INSERT OR IGNORE INTO main.insight_folded SELECT * FROM archived.insight_folded
               WHERE at - at % {bucket} IN (SELECT at FROM temp.taken);
             DELETE FROM main.event WHERE insight_key_hash(key) IN (SELECT h FROM main.insight_folded);",
            bucket = kuvo_store::insight_rollup::BUCKET
        ))?;
        tx.execute(
            "INSERT INTO main.insight_rollup SELECT * FROM archived.insight_rollup
               WHERE at IN (SELECT at FROM temp.taken) AND computer IN (SELECT value FROM json_each(?1))",
            [&origins],
        )?;
        tx.execute_batch("DROP TABLE temp.taken;")?;
    }
    if recovered != 0 {
        tx.execute("DELETE FROM main.state WHERE key = 'prices-v1'", [])?;
    }
    if seq != before {
        tx.execute("INSERT INTO main.state VALUES ('sequence', ?1) ON CONFLICT(key) DO UPDATE SET body = excluded.body", [seq.to_string()])?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod insights_tests {
    use super::merge_insights;
    use crate::backup::recovery::InsightOrigins;

    /// An Insights index at `version`, holding one record.
    fn index(path: &std::path::Path, version: u32, key: &str, body: &str) {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE state (key TEXT PRIMARY KEY, body TEXT NOT NULL);
             CREATE TABLE event (key TEXT PRIMARY KEY, seq INTEGER, sender TEXT, received INTEGER NOT NULL,
               at INTEGER NOT NULL, session TEXT NOT NULL, computer TEXT NOT NULL, bot TEXT, bot_name TEXT, title TEXT,
               provider TEXT NOT NULL, account TEXT, model TEXT, agent TEXT, human INTEGER NOT NULL, partial INTEGER NOT NULL,
               cost REAL, tokens INTEGER, input INTEGER, cache_read INTEGER, cache_write INTEGER, output INTEGER,
               skills TEXT NOT NULL, body TEXT NOT NULL, supersedes TEXT, processed INTEGER);
             PRAGMA journal_mode=WAL;",
        )
        .unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        db.execute(
            "INSERT INTO event VALUES (?1,1,NULL,5,5,'ses','own',NULL,NULL,'A title','claude','own/claude',NULL,NULL,0,0,0.5,10,10,0,0,0,'[]',?2,NULL,10)",
            [key, body],
        )
        .unwrap();
    }

    #[test]
    fn a_backup_of_an_index_whose_bodies_are_slimmed_restores() {
        let temp = tempfile::tempdir().unwrap();
        let (main, archived) = (temp.path().join("main.sqlite"), temp.path().join("archived.sqlite"));
        // Written since #5574 (in `insights-2.sqlite`): the body without what its columns hold.
        // (Rows are merged with their columns, so it reads the same.)
        let slim = r#"{"key":0,"at":0,"session":0,"call":"c","computer":0,"provider":0,"account":0,"title":0,"skills":0}"#;
        index(&main, 1, "kept", slim);
        index(&archived, 1, "restored", slim);
        let scope = InsightOrigins {
            own: "own".into(),
            accepted: vec!["own".into()],
        };
        merge_insights(Some(&main), &archived, &scope).unwrap();
        let db = rusqlite::Connection::open(&main).unwrap();
        let body: String = db
            .query_row("SELECT body FROM event WHERE key='restored'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(body, slim);
        // COMPAT(2027-03-11): A computer still on the index from before #5574 has it copied to the new path first,
        // as its move would, and the backup merged into that: the older one is left as it was.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        let (older, newer) = (temp.path().join("insights.sqlite"), temp.path().join("insights-2.sqlite"));
        index(&older, 1, "mine", r#"{"key":"mine"}"#);
        let before = std::fs::read(&older).unwrap();
        super::copy_insights(&older, &newer).unwrap();
        merge_insights(Some(&newer), &archived, &scope).unwrap();
        let db = rusqlite::Connection::open(&newer).unwrap();
        let keys: Vec<String> = db
            .prepare("SELECT key FROM event ORDER BY key")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(keys, ["mine", "restored"]);
        assert_eq!(std::fs::read(&older).unwrap(), before);
        // A later format than this build knows is still refused.
        let future = temp.path().join("future.sqlite");
        index(&future, 2, "later", "{}");
        assert!(merge_insights(Some(&main), &future, &scope).is_err());
    }

    /// A backup's rollups (#5599) are restored for each quarter hour the index has none of, with
    /// the keys of the records they hold; a record either holds is counted once.
    #[test]
    fn a_backup_with_rollups_restores_them_and_counts_each_record_once() {
        use kuvo_store::insight_rollup::{BUCKET, key_hash, schema_in};
        let temp = tempfile::tempdir().unwrap();
        let (main, archived) = (temp.path().join("main.sqlite"), temp.path().join("archived.sqlite"));
        let (here, there) = (BUCKET * 1000, BUCKET * 2000);
        // Each holds a record the other folded: this index, one in the quarter hour only the
        // backup has rolled up; the backup, one in the quarter hour this index has.
        index(&main, 1, "folded-there", "{}");
        index(&archived, 1, "folded-here", "{}");
        let rollup = |path: &std::path::Path, at: i64, folded: &[&str]| {
            let db = rusqlite::Connection::open(path).unwrap();
            schema_in(&db, "main").unwrap();
            db.execute(
                "INSERT INTO insight_rollup(at,last,session,computer,provider,human,skills,n,unpriced,partial,cost,tokens)
                 VALUES(?1,?1,'old','own','claude',0,'[]',3,0,0,1.5,30)",
                [at],
            )
            .unwrap();
            for key in folded {
                db.execute("INSERT INTO insight_folded VALUES(?,?,0)", rusqlite::params![key_hash(key), at]).unwrap();
            }
        };
        rollup(&main, here, &["folded-here"]);
        rollup(&archived, here, &["one-of-here"]);
        rollup(&archived, there, &["folded-there"]);
        let db = rusqlite::Connection::open(&main).unwrap();
        db.execute("UPDATE event SET at=? WHERE key='folded-there'", [there + 5]).unwrap();
        drop(db);
        let scope = InsightOrigins {
            own: "own".into(),
            accepted: vec!["own".into()],
        };
        merge_insights(Some(&main), &archived, &scope).unwrap();
        let db = rusqlite::Connection::open(&main).unwrap();
        let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        // This index's quarter hour is its own; the backup's other one is restored.
        assert_eq!(count(&format!("SELECT COUNT(*) FROM insight_rollup WHERE at={here}")), 1);
        assert_eq!(count(&format!("SELECT COUNT(*) FROM insight_rollup WHERE at={there}")), 1);
        // Neither record counts twice: each is held in a rollup only.
        assert_eq!(count("SELECT COUNT(*) FROM event"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM insight_folded"), 2);
    }
}
