//! Disposable SQLite index of the artifact journal (`artifacts/index-v1.sqlite`),
//! matching `box/src/link/artifacts/index.ts` schema and semantics 1:1.

use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OptionalExtension, params};

use super::{kinds::{Kind, PICTURE_EXTENSIONS}, store::{Artifact, ArtifactHeader, Scope, Version}};

pub struct ArtifactIndex { log: PathBuf, db: Connection }

/// A rebuild has potentially thousands of versions of one output. Folding
/// each journal line back into its growing JSON body reads and writes that
/// entire history again (quadratic). Stage the latest header and each version
/// separately in staging tables in the index's database, then assemble each
/// output only once. The journal remains the authority; the whole rebuild
/// and its stamp are still one transaction.
pub(super) struct Replay<'a> { index: &'a ArtifactIndex }

impl Replay<'_> {
    pub(super) fn put_entry(&self, header: ArtifactHeader, version: Option<Version>) -> io::Result<()> {
        let db = &self.index.db;
        let body = serde_json::to_string(&header).map_err(io::Error::other)?;
        db.prepare_cached("INSERT OR REPLACE INTO replay_headers VALUES (?, ?)").map_err(io::Error::other)?
            .execute(params![header.id, body]).map_err(io::Error::other)?;
        if let Some(version) = version {
            // Version numbers are u64, not SQLite's signed integers. The
            // big-endian key sorts in unsigned order, including duplicate
            // numbers whose later journal entry replaces the earlier one.
            let number = version.n.to_be_bytes();
            let body = serde_json::to_string(&version).map_err(io::Error::other)?;
            db.prepare_cached("INSERT OR REPLACE INTO replay_versions VALUES (?, ?, ?)").map_err(io::Error::other)?
                .execute(params![header.id, number.as_slice(), body]).map_err(io::Error::other)?;
        }
        // As in incremental folding, keep every scope seen in the journal.
        self.index.put_scope(&header)
    }

    fn finish(&self) -> io::Result<()> {
        let db = &self.index.db;
        let mut headers = db.prepare("SELECT body FROM replay_headers ORDER BY id").map_err(io::Error::other)?;
        let mut rows = headers.query([]).map_err(io::Error::other)?;
        let mut versions = db.prepare("SELECT body FROM replay_versions WHERE id = ? ORDER BY n").map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let body: String = row.get(0).map_err(io::Error::other)?;
            let header: ArtifactHeader = serde_json::from_str(&body).map_err(io::Error::other)?;
            let bodies = versions.query_map([&header.id], |row| row.get::<_, String>(0)).map_err(io::Error::other)?;
            let versions = bodies.map(|body| {
                let body = body.map_err(io::Error::other)?;
                serde_json::from_str(&body).map_err(io::Error::other)
            }).collect::<io::Result<Vec<Version>>>()?;
            self.index.put(&Artifact::from_header(header, versions))?;
        }
        Ok(())
    }
}

impl ArtifactIndex {
    pub fn open(log: PathBuf, file: &Path) -> io::Result<Self> {
        ensure_private_file(file)?;
        let db = Connection::open(file).map_err(io::Error::other)?;
        db.busy_timeout(std::time::Duration::from_secs(3)).map_err(io::Error::other)?;
        // The journal is authoritative and the index is open for the resident's
        // lifetime. Keep each committed page in the WAL until a batched checkpoint,
        // rather than rewriting it and its rollback journal on every output.
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0)).map_err(io::Error::other)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(io::Error::other(format!("Outputs index did not enter WAL mode: {mode}")));
        }
        // A large journal replay can grow the WAL far beyond the usual auto-
        // checkpoint. At the next safe recycle, release that high-water allocation
        // without adding another checkpoint or interfering with concurrent readers.
        let page_size: i64 = db.query_row("PRAGMA page_size", [], |row| row.get(0)).map_err(io::Error::other)?;
        let checkpoint: i64 = db.query_row("PRAGMA wal_autocheckpoint", [], |row| row.get(0)).map_err(io::Error::other)?;
        let wal_limit = (32 + checkpoint * (page_size + 24)).max(4 * 1024 * 1024);
        db.pragma_update(None, "journal_size_limit", wal_limit).map_err(io::Error::other)?;
        db.execute_batch(
            "PRAGMA synchronous = FULL; PRAGMA cache_size = -1024; PRAGMA temp_store = FILE;
             CREATE TABLE IF NOT EXISTS state (stamp TEXT NOT NULL, lines INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS artifact (id TEXT PRIMARY KEY, pinned INTEGER NOT NULL, updated TEXT NOT NULL, body TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS artifact_order ON artifact(pinned DESC, updated DESC, id DESC);
             CREATE TABLE IF NOT EXISTS scope (kind TEXT, name TEXT, id TEXT, PRIMARY KEY (kind, name, id)) WITHOUT ROWID;",
        ).map_err(io::Error::other)?;
        Ok(Self { log, db })
    }

    pub(crate) fn get_checked(&self, id: &str) -> io::Result<Option<Artifact>> {
        let mut query = self.db.prepare_cached("SELECT body FROM artifact WHERE id = ?").map_err(io::Error::other)?;
        let body: Option<String> = query.query_row([id], |r| r.get(0)).optional().map_err(io::Error::other)?;
        body.map(|body| serde_json::from_str(&body).map_err(io::Error::other)).transpose()
    }

    pub fn get(&self, id: &str) -> Option<Artifact> {
        self.get_checked(id).ok().flatten()
    }

    /// Fold exactly one authoritative journal entry. An operation may write
    /// several entries; a newly prepared version must not be included in a
    /// checkpoint before its own journal entry has been appended.
    fn put_entry(&self, previous: Option<Artifact>, header: ArtifactHeader, version: Option<Version>) -> io::Result<()> {
        let mut artifact = match previous {
            Some(mut existing) => { existing.header = header; existing }
            None => Artifact::from_header(header, Vec::new()),
        };
        if let Some(version) = version {
            match artifact.versions.binary_search_by_key(&version.n, |v| v.n) {
                Ok(pos) => artifact.versions[pos] = version,
                Err(pos) => artifact.versions.insert(pos, version),
            }
        }
        self.put(&artifact)
    }

    pub fn put(&self, artifact: &Artifact) -> io::Result<()> {
        let body = serde_json::to_string(artifact).map_err(io::Error::other)?;
        self.db.prepare_cached(
            "INSERT INTO artifact VALUES (?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET pinned=excluded.pinned,updated=excluded.updated,body=excluded.body WHERE artifact.body IS NOT excluded.body OR artifact.pinned IS NOT excluded.pinned OR artifact.updated IS NOT excluded.updated",
        ).map_err(io::Error::other)?
            .execute(params![artifact.id, i32::from(artifact.pinned.is_some()), artifact.updated, body]).map_err(io::Error::other)?;
        self.put_scope(&artifact.header)
    }

    fn put_scope(&self, header: &ArtifactHeader) -> io::Result<()> {
        let mut add = self.db.prepare_cached("INSERT OR IGNORE INTO scope VALUES (?, ?, ?)").map_err(io::Error::other)?;
        for s in &header.where_.sessions { add.execute(params!["session", s, header.id]).map_err(io::Error::other)?; }
        for b in &header.where_.bots { add.execute(params!["bot", b, header.id]).map_err(io::Error::other)?; }
        Ok(())
    }

    pub(crate) fn drop_id(&self, id: &str) -> io::Result<()> {
        self.db.execute("DELETE FROM artifact WHERE id = ?", [id]).map_err(io::Error::other)?;
        self.db.execute("DELETE FROM scope WHERE id = ?", [id]).map_err(io::Error::other)?;
        Ok(())
    }

    /// Drop an artifact and its scope rows by their keys, without scanning the scope table.
    pub(crate) fn drop_artifact(&self, artifact: &Artifact) -> io::Result<()> {
        self.db.execute("DELETE FROM artifact WHERE id = ?", [&artifact.id]).map_err(io::Error::other)?;
        let mut remove = self.db.prepare_cached("DELETE FROM scope WHERE kind = ? AND name = ? AND id = ?").map_err(io::Error::other)?;
        for s in &artifact.where_.sessions { remove.execute(params!["session", s, artifact.id]).map_err(io::Error::other)?; }
        for b in &artifact.where_.bots { remove.execute(params!["bot", b, artifact.id]).map_err(io::Error::other)?; }
        Ok(())
    }

    /// Keep the SQLite cursor alive while the caller reads one artifact at a time.
    /// In particular, a storage count or the first page never needs every body.
    pub(crate) fn read_values<T>(&self, scope: &Scope, ordered: bool, read: impl FnOnce(&mut dyn Iterator<Item = Artifact>) -> T) -> T {
        let order = if ordered { " ORDER BY pinned DESC, updated DESC, artifact.id DESC" } else { "" };
        let (filter, args): (&str, Vec<&str>) = match (scope.session.as_deref(), scope.bot.as_deref()) {
            (Some(s), _) => (" WHERE artifact.id IN (SELECT id FROM scope WHERE kind = ? AND name = ?)", vec!["session", s]),
            (_, Some(b)) => (" WHERE artifact.id IN (SELECT id FROM scope WHERE kind = ? AND name = ?)", vec!["bot", b]),
            _ => ("", Vec::new()),
        };
        let Ok(mut stmt) = self.db.prepare(&format!("SELECT body FROM artifact{filter}{order}")) else { return read(&mut std::iter::empty()) };
        let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0)) else { return read(&mut std::iter::empty()) };
        read(&mut rows.filter_map(Result::ok).filter_map(|b| serde_json::from_str(&b).ok()))
    }

    fn pair_query(&self, sql: &str, after: &str) -> Vec<(String, String)> {
        let Ok(mut stmt) = self.db.prepare_cached(sql) else { return Vec::new() };
        let Ok(rows) = stmt.query_map([after], |r| Ok((r.get(0)?, r.get(1)?))) else { return Vec::new() };
        rows.filter_map(Result::ok).collect()
    }

    pub(crate) fn page_checked(&self, after: &str) -> io::Result<Vec<(String, String)>> {
        let mut query = self.db.prepare_cached("SELECT id, body FROM artifact WHERE id > ? ORDER BY id LIMIT 64").map_err(io::Error::other)?;
        let rows = query.query_map([after], |r| Ok((r.get(0)?, r.get(1)?))).map_err(io::Error::other)?;
        rows.collect::<rusqlite::Result<_>>().map_err(io::Error::other)
    }

    pub fn page(&self, after: &str) -> Vec<(String, String)> {
        self.pair_query("SELECT id, body FROM artifact WHERE id > ? ORDER BY id LIMIT 64", after)
    }

    pub fn paths(&self, after: &str) -> Vec<(String, String)> {
        self.pair_query("SELECT id, json_extract(body, '$.path') AS path FROM artifact WHERE id > ? ORDER BY id LIMIT 64", after)
    }

    pub(crate) fn months_checked(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.log)? {
            let entry = entry?;
            if let Ok(name) = entry.file_name().into_string() && name.ends_with(".jsonl") {
                if !entry.file_type()?.is_file() { return Err(io::ErrorKind::InvalidData.into()) }
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }
    fn stamp(&self) -> io::Result<String> {
        let mut parts = Vec::new();
        for name in self.months_checked()? {
            let (ino, size, mtime_ns) = file_stamp_parts(&fs::metadata(self.log.join(&name))?);
            parts.push(serde_json::json!([name, ino.to_string(), size.to_string(), mtime_ns.to_string()]));
        }
        // Force an authoritative replay once on upgrade from tolerant journals.
        serde_json::to_string(&parts).map(|stamp| format!("strict-v1:{stamp}")).map_err(io::Error::other)
    }

    pub fn update<T, E: From<io::Error>>(&mut self, work: impl FnOnce(&Self) -> Result<T, E>) -> Result<T, E> {
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(io::Error::other)?;
        match work(self) {
            Ok(val) => match self.db.execute_batch("COMMIT") {
                Ok(()) => Ok(val),
                Err(error) => { let _ = self.db.execute_batch("ROLLBACK"); Err(io::Error::other(error).into()) }
            },
            Err(err) => { let _ = self.db.execute_batch("ROLLBACK"); Err(err) }
        }
    }

    pub(super) fn load<E: From<io::Error>>(&mut self, replay: impl FnOnce(&Replay<'_>) -> Result<usize, E>) -> Result<usize, E> {
        let stamp = self.stamp()?;
        let prev: Option<(String, i64)> = self.db
            .query_row("SELECT stamp, lines FROM state", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional().map_err(io::Error::other)?;
        if let Some((prev_stamp, prev_lines)) = prev && prev_stamp == stamp {
            return Ok(prev_lines.max(0) as usize);
        }
        self.update(|this| {
            this.db.execute_batch(
                "DELETE FROM state; DELETE FROM scope; DELETE FROM artifact;
                 CREATE TABLE replay_headers (id TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
                 CREATE TABLE replay_versions (id TEXT, n BLOB, body TEXT NOT NULL, PRIMARY KEY(id, n)) WITHOUT ROWID;"
            ).map_err(io::Error::other)?;
            let staging = Replay { index: this };
            let lines = replay(&staging)?;
            staging.finish()?;
            this.db.execute_batch("DROP TABLE replay_versions; DROP TABLE replay_headers;").map_err(io::Error::other)?;
            this.db.execute("INSERT INTO state VALUES (?, ?)", params![stamp, lines as i64]).map_err(io::Error::other)?;
            Ok(lines)
        })
    }

    pub fn appended(&mut self, previous: Option<Artifact>, artifact: &Artifact, version: Option<&Version>, consistent: bool) -> io::Result<usize> {
        let stamp = self.stamp()?;
        self.update::<usize, io::Error>(|this| {
            this.put_entry(previous, artifact.header.clone(), version.cloned())?;
            this.db.query_row("UPDATE state SET stamp = CASE WHEN ? THEN ? ELSE stamp END, lines = lines + 1 RETURNING lines", params![consistent, stamp], |row| row.get(0)).map_err(io::Error::other)
        })
    }

    /// Count the smallest compatible journal, not just the number of files:
    /// all retained versions must survive a replay.
    pub(crate) fn live_lines(&self) -> io::Result<usize> {
        self.db.query_row("SELECT COALESCE(SUM(MAX(1, COALESCE(json_array_length(body, '$.versions'), 0))), 0) FROM artifact", [], |row| row.get(0)).map_err(io::Error::other)
    }

    /// Mark a derived-only transaction stale before changing its rows. A
    /// cut before checkpoint publication must replay the unchanged journal.
    pub fn invalidate(&self) -> io::Result<()> {
        self.db.execute("UPDATE state SET stamp = ''", []).map_err(io::Error::other)?;
        Ok(())
    }

    pub fn compacted(&self, lines: usize) -> io::Result<()> {
        let stamp = self.stamp()?;
        self.db.execute("UPDATE state SET stamp = ?, lines = ?", params![stamp, lines as i64]).map_err(io::Error::other)?;
        Ok(())
    }
}

fn ensure_private_file(file: &Path) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    kuvo_os::files::private_on_create(opts.create(true).append(true));
    opts.open(file).map(|_| ())
}

fn file_stamp_parts(meta: &fs::Metadata) -> (u64, u64, i128) {
    (kuvo_os::files::inode(meta), meta.len(), kuvo_os::files::modified_ns(meta))
}

impl ArtifactIndex {
    /// The records in `sessions` (all, without), latest changed first (pinned before), from the
    /// first at or below `from` (pinned, `updated`), each with every one of `words` in its path
    /// (in ASCII any case); given to `take` one at a time while it wants more. A page of a long
    /// list reads only as far as it shows, not the whole record.
    pub fn ordered(
        &self,
        sessions: Option<&[String]>,
        words: &[String],
        kind: Option<Kind>,
        from: Option<(i64, &str)>,
        mut take: impl FnMut(Artifact) -> bool,
    ) -> io::Result<()> {
        let mut clauses = Vec::new();
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(sessions) = sessions {
            clauses.push(format!(
                "artifact.id IN (SELECT id FROM scope WHERE kind = 'session' AND name IN ({}))",
                vec!["?"; sessions.len()].join(", ")
            ));
            args.extend(sessions.iter().map(|s| s.clone().into()));
        }
        for word in words.iter().filter(|word| word.is_ascii()) {
            let escaped = word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            clauses.push("json_extract(body, '$.path') LIKE ? ESCAPE '\\'".to_owned());
            args.push(format!("%{escaped}%").into());
        }
        if let Some(kind) = kind {
            let mut matches = vec!["json_extract(body, '$.kind') = json_extract(?, '$')"];
            args.push(serde_json::to_string(&kind).map_err(io::Error::other)?.into());
            if kind == Kind::Image {
                for extension in PICTURE_EXTENSIONS {
                    matches.push("lower(json_extract(body, '$.name')) LIKE ?");
                    args.push(format!("%.{extension}").into());
                    matches.push("lower(json_extract(body, '$.name')) = ?");
                    args.push((*extension).to_owned().into());
                }
            }
            clauses.push(format!("({})", matches.join(" OR ")));
        }
        if let Some((_, updated)) = from.filter(|_| kind.is_some()) {
            clauses.push("updated <= ?".to_owned());
            args.push(updated.to_owned().into());
        } else if let Some((pinned, updated)) = from {
            clauses.push("(pinned < ? OR (pinned = ? AND updated <= ?))".to_owned());
            args.extend([i64::from(pinned > 0).into(), i64::from(pinned > 0).into(), updated.to_owned().into()]);
        }
        let filter = if clauses.is_empty() { String::new() } else { format!(" WHERE {}", clauses.join(" AND ")) };
        let pinned = if kind.is_some() { "" } else { "pinned DESC, " };
        let mut statement = self.db
            .prepare(&format!("SELECT body FROM artifact{filter} ORDER BY {pinned}updated DESC, artifact.id DESC"))
            .map_err(io::Error::other)?;
        let mut rows = statement.query(rusqlite::params_from_iter(args)).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let body: String = row.get(0).map_err(io::Error::other)?;
            let Ok(artifact) = serde_json::from_str::<Artifact>(&body) else { continue };
            if !take(artifact) { break; }
        }
        Ok(())
    }
}
