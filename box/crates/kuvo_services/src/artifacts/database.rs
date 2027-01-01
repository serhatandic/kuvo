//! The artifacts' database (`artifacts/artifacts.db`): each file the agents made or changed, and
//! each of its versions. The running Kuvo is its only writer. One change is one transaction.

use std::{path::Path, time::Duration};

use kuvo_store::sqlite;
use rusqlite::{
    Connection, OptionalExtension, Result, Row, Transaction, TransactionBehavior, params, types::{Type, Value},
};
use serde::{Serialize, de::DeserializeOwned};

use super::{
    kinds::{Kind, PICTURE_EXTENSIONS},
    store::{Artifact, ArtifactHeader, Scope, StoreError, Summary, Version},
};

pub const FILE: &str = "artifacts.db";
const FAMILY: &str = "Artifacts";
const BUSY: Duration = Duration::from_secs(3);

// `json` is the whole record, and the other columns are read from it. `copy` is the hash of the
// copy a version keeps.
const STEPS: &[fn(&Connection) -> Result<()>] = &[|db| {
    db.execute_batch(
        "CREATE TABLE artifact (id TEXT PRIMARY KEY, pinned INTEGER NOT NULL, updated TEXT NOT NULL, json TEXT NOT NULL);
         CREATE INDEX artifact_order ON artifact (pinned DESC, updated DESC, id DESC);
         CREATE TABLE version (id TEXT NOT NULL, n INTEGER NOT NULL, copy TEXT, size INTEGER NOT NULL, json TEXT NOT NULL,
            PRIMARY KEY (id, n));
         CREATE INDEX version_copy ON version (copy, size) WHERE copy IS NOT NULL;
         CREATE TABLE scope (kind TEXT NOT NULL, name TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (kind, name, id)) WITHOUT ROWID;",
    )
}];

pub struct ArtifactDatabase(pub(super) Connection);

fn text(record: &impl Serialize) -> Result<String> {
    serde_json::to_string(record).map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

fn record<T: DeserializeOwned>(row: &Row<'_>, column: usize) -> Result<T> {
    serde_json::from_str(row.get_ref(column)?.as_str()?)
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, error.into()))
}

fn integer(number: u64) -> Result<i64> {
    i64::try_from(number).map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

impl ArtifactDatabase {
    pub fn open(root: &Path) -> std::result::Result<Self, StoreError> {
        Ok(Self(sqlite::open_wal(&root.join(FILE), BUSY, FAMILY, STEPS)?))
    }

    /// All that `work` does is saved together once it answers, or none of it.
    pub fn write<T>(&self, work: impl FnOnce(&Self) -> std::result::Result<T, StoreError>) -> std::result::Result<T, StoreError> {
        let transaction = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        let done = work(self)?;
        kuvo_store::fence::check()?;
        transaction.commit()?;
        Ok(done)
    }

    pub fn put(&self, header: &ArtifactHeader) -> Result<()> {
        self.0.prepare_cached(
            "INSERT INTO artifact (id, pinned, updated, json) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET pinned = excluded.pinned, updated = excluded.updated, json = excluded.json",
        )?.execute(params![header.id, header.pinned.is_some(), header.updated, text(header)?])?;
        let mut scope = self.0.prepare_cached("INSERT OR IGNORE INTO scope (kind, name, id) VALUES (?1, ?2, ?3)")?;
        for session in &header.where_.sessions { scope.execute(["session", session, &header.id])?; }
        for bot in &header.where_.bots { scope.execute(["bot", bot, &header.id])?; }
        Ok(())
    }

    pub fn put_version(&self, id: &str, version: &Version) -> Result<()> {
        self.0.prepare_cached(
            "INSERT INTO version (id, n, copy, size, json) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (id, n) DO UPDATE SET copy = excluded.copy, size = excluded.size, json = excluded.json",
        )?.execute(params![id, integer(version.n)?, version.copy(), integer(version.size)?, text(version)?])?;
        Ok(())
    }

    fn versions(&self, id: &str) -> Result<Vec<Version>> {
        self.0.prepare_cached("SELECT json FROM version WHERE id = ?1 ORDER BY n")?
            .query_map([id], |row| record(row, 0))?.collect()
    }

    fn whole(&self, header: ArtifactHeader) -> Result<Artifact> {
        let versions = self.versions(&header.id)?;
        Ok(Artifact { header, versions })
    }

    pub fn get(&self, id: &str) -> Result<Option<Artifact>> {
        let header = self.0.prepare_cached("SELECT json FROM artifact WHERE id = ?1")?
            .query_row([id], |row| record(row, 0)).optional()?;
        header.map(|header| self.whole(header)).transpose()
    }

    /// Every artifact's ID, path, kind and type.
    pub fn types(&self, mut take: impl FnMut(&str, &str, Kind, &str)) -> Result<()> {
        let mut all = self.0.prepare("SELECT id, json_extract(json, '$.path'), json_extract(json, '$.kind', '$.type') FROM artifact")?;
        let mut rows = all.query([])?;
        while let Some(row) = rows.next()? {
            let (kind, mime): (Kind, String) = record(row, 2)?;
            take(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?, kind, &mime);
        }
        Ok(())
    }

    /// Every version that keeps a copy, as (ID, number, copy).
    pub fn copies(&self, mut take: impl FnMut(&str, u64, &str)) -> Result<()> {
        let mut all = self.0.prepare("SELECT id, n, copy FROM version WHERE copy IS NOT NULL")?;
        let mut rows = all.query([])?;
        while let Some(row) = rows.next()? {
            take(row.get_ref(0)?.as_str()?, row.get::<_, i64>(1)?.cast_unsigned(), row.get_ref(2)?.as_str()?);
        }
        Ok(())
    }

    /// The files whose last copy goes some time after they do, as (ID, path, since when it's gone).
    pub fn go_with_their_file(&self) -> Result<Vec<(String, String, Option<String>)>> {
        self.0.prepare(
            "SELECT id, json_extract(json, '$.path'), json_extract(json, '$.gone') FROM artifact
             WHERE pinned = 0 AND json_extract(json, '$.shown') IS NULL AND json_extract(json, '$.kind') NOT IN ('memory', 'skill')",
        )?.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect()
    }

    /// Forgets an artifact. The copies its versions kept.
    pub fn remove(&self, id: &str) -> Result<Vec<String>> {
        let copies = self.0.prepare_cached("DELETE FROM version WHERE id = ?1 RETURNING copy")?
            .query_map([id], |row| row.get::<_, Option<String>>(0))?.filter_map(Result::transpose).collect::<Result<_>>()?;
        self.0.prepare_cached("DELETE FROM artifact WHERE id = ?1")?.execute([id])?;
        Ok(copies)
    }

    /// Forgets whose the removed artifacts were.
    pub fn forget_scopes(&self) -> Result<()> {
        self.0.execute("DELETE FROM scope WHERE id NOT IN (SELECT id FROM artifact)", []).map(drop)
    }

    /// Every artifact's ID and path.
    pub fn paths(&self) -> Result<Vec<(String, String)>> {
        self.0.prepare("SELECT id, json_extract(json, '$.path') FROM artifact")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
    }

    /// The copy a version keeps now.
    pub fn copy_of(&self, id: &str, n: u64) -> Result<Option<String>> {
        let copy = self.0.prepare_cached("SELECT copy FROM version WHERE id = ?1 AND n = ?2")?
            .query_row(params![id, integer(n)?], |row| row.get(0)).optional()?;
        Ok(copy.flatten())
    }

    pub fn uses(&self, copy: &str) -> Result<bool> {
        self.0.prepare_cached("SELECT EXISTS (SELECT 1 FROM version WHERE copy = ?1)")?.query_row([copy], |row| row.get(0))
    }

    /// What all copies take on disk, each counted once.
    pub fn copy_bytes(&self) -> Result<u64> {
        self.0.prepare_cached("SELECT coalesce(sum(size), 0) FROM (SELECT max(size) AS size FROM version WHERE copy IS NOT NULL GROUP BY copy)")?
            .query_row([], |row| row.get::<_, i64>(0)).map(i64::cast_unsigned)
    }

    /// The versions whose copies may go, oldest first, as (ID, number, when, size): all but the
    /// newest one kept of each file. A pinned file keeps all, as do a bot's memory and skills.
    pub fn older(&self) -> Result<Vec<(String, u64, String, u64)>> {
        self.0.prepare_cached(
            "SELECT version.id, n, json_extract(version.json, '$.at') AS at, size FROM version JOIN artifact ON artifact.id = version.id
             WHERE copy IS NOT NULL AND pinned = 0 AND json_extract(artifact.json, '$.kind') NOT IN ('memory', 'skill')
                AND n < (SELECT max(n) FROM version AS kept WHERE kept.id = version.id AND kept.copy IS NOT NULL)
             ORDER BY at",
        )?.query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)?.cast_unsigned(), row.get(2)?, row.get::<_, i64>(3)?.cast_unsigned())))?.collect()
    }

    /// Read a scope's artifacts one at a time: a count or a first page never needs them all.
    pub fn read_values<T>(&self, scope: &Scope, ordered: bool, read: impl FnOnce(&mut dyn Iterator<Item = Artifact>) -> T) -> Result<T> {
        let order = if ordered { " ORDER BY pinned DESC, updated DESC, id DESC" } else { "" };
        let within = match (&scope.session, &scope.bot) {
            (Some(session), _) => Some(["session", session]),
            (_, Some(bot)) => Some(["bot", bot]),
            _ => None,
        };
        let filter = if within.is_some() { " WHERE id IN (SELECT id FROM scope WHERE kind = ? AND name = ?)" } else { "" };
        let mut query = self.0.prepare(&format!("SELECT json FROM artifact{filter}{order}"))?;
        let headers = query.query_map(rusqlite::params_from_iter(within.into_iter().flatten()), |row| record(row, 0))?;
        // (One that can't be read is left out of a list.)
        Ok(read(&mut headers.filter_map(|header| self.whole(header.ok()?).ok())))
    }

    /// The row needed for one output, without decoding its earlier versions.
    pub(super) fn output(&self, id: &str) -> Result<Summary> {
        self.0.prepare_cached(
            "SELECT json, (SELECT json FROM version WHERE version.id = artifact.id ORDER BY n DESC LIMIT 1),
                (SELECT count(*) FROM version WHERE version.id = artifact.id AND json_extract(json, '$.before') IS NOT 1)
             FROM artifact WHERE id = ?1"
        )?.query_row([id], |row| Ok(Summary {
            header: record(row, 0)?, latest: record(row, 1)?, versions: row.get(2)?,
        }))
    }

    /// The records in `sessions` (all, without), latest changed first (pinned before),
    /// each with every one of `words` in its path (in ASCII any case).
    pub fn ordered<E: From<rusqlite::Error>>(
        &self,
        sessions: Option<&[String]>,
        words: &[String],
        kind: Option<Kind>,
        mut take: impl FnMut(Summary) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let mut clauses = Vec::new();
        let mut args: Vec<Value> = Vec::new();
        if let Some(sessions) = sessions {
            clauses.push(format!("id IN (SELECT id FROM scope WHERE kind = 'session' AND name IN ({}))", vec!["?"; sessions.len()].join(", ")));
            args.extend(sessions.iter().map(|s| s.clone().into()));
        }
        for word in words.iter().filter(|word| word.is_ascii()) {
            let escaped = word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            clauses.push("json_extract(json, '$.path') LIKE ? ESCAPE '\\'".to_owned());
            args.push(format!("%{escaped}%").into());
        }
        if let Some(kind) = kind {
            let mut matches = vec!["json_extract(json, '$.kind') = json_extract(?, '$')"];
            args.push(text(&kind)?.into());
            if kind == Kind::Image {
                for extension in PICTURE_EXTENSIONS {
                    matches.push("lower(json_extract(json, '$.name')) LIKE ?");
                    args.push(format!("%.{extension}").into());
                    matches.push("lower(json_extract(json, '$.name')) = ?");
                    args.push((*extension).to_owned().into());
                }
            }
            clauses.push(format!("({})", matches.join(" OR ")));
        }
        let filter = if clauses.is_empty() { String::new() } else { format!(" WHERE {}", clauses.join(" AND ")) };
        let pinned = if kind.is_some() { "" } else { "pinned DESC, " };
        let mut query = self.0.prepare(&format!(
            "SELECT json, (SELECT json FROM version WHERE version.id = artifact.id ORDER BY n DESC LIMIT 1),
                (SELECT count(*) FROM version WHERE version.id = artifact.id AND json_extract(json, '$.before') IS NOT 1) AS versions
             FROM artifact{filter} ORDER BY {pinned}updated DESC, id DESC"
        ))?;
        let mut rows = query.query(rusqlite::params_from_iter(args))?;
        while let Some(row) = rows.next()? {
            let versions = row.get::<_, i64>(2)? as usize;
            if versions == 0 { continue; }
            take(Summary { header: record(row, 0)?, latest: record(row, 1)?, versions })?;
        }
        Ok(())
    }
}
