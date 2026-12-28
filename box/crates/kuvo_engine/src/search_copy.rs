//! A rental publishes only the settled part of its own index. The other computer keeps
//! those rows in a separate derived index, with just enough of the headers to reproduce
//! grouping, order and snippets. It can never open a session or read a transcript here.

use std::{collections::BTreeMap, io, path::Path, time::Duration};

use kuvo_store::sqlite;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::{
    Engine, SearchFound, SearchResult,
    search::{self, Listed},
    search_words as index, sessions,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Header {
    pub id: String,
    pub updated: u64,
    title: String,
    parent: String,
}

impl Header {
    fn brief(&self) -> Value {
        json!({"id": self.id, "title": self.title, "time": {"updated": self.updated}})
    }
}

pub struct Catalog {
    /// All the sessions that are still searchable, including any whose words aren't ready.
    pub headers: BTreeMap<String, Header>,
    pub ready: BTreeMap<String, u64>,
}

impl Engine {
    pub fn indexed_rounds(&self) -> watch::Receiver<()> {
        self.search_words.rounds.subscribe()
    }

    pub async fn search_catalog(&self) -> io::Result<Catalog> {
        let source = self.agent_sessions.get().ok_or_else(|| io::Error::other("The session list isn't ready."))?;
        let rows = source.listing().await?;
        let engine = self.clone();
        kuvo_os::threads::off_runtime(true, move || {
            let mut headers = BTreeMap::new();
            let mut ready = BTreeMap::new();
            let listed: Vec<_> = rows.iter().map(|row| Listed::of(&row.header)).collect();
            let kept = engine.search_words.with(|db| index::all(db))?;
            let until = kuvo_store::now_ms_u64().saturating_sub(index::SETTLED.as_millis() as u64);
            for (top, children) in search::searched(&listed) {
                for at in [top].into_iter().chain(children) {
                    let row = &listed[at];
                    let field =
                        |key: &str| rows[at].header.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
                    let header = Header {
                        id: row.id.into(),
                        updated: row.updated,
                        title: field("title"),
                        parent: field("parentID"),
                    };
                    if row.updated <= until && kept.get(row.id).is_some_and(|old| old.updated == row.updated) {
                        ready.insert(header.id.clone(), row.updated);
                    }
                    headers.insert(header.id.clone(), header);
                }
            }
            Ok(Catalog { headers, ready })
        })
        .await?
    }

    /// Called on the blocking pool, one batch at a time.
    pub fn indexed_text(
        &self,
        id: &str,
        updated: u64,
        base: Option<u64>,
    ) -> io::Result<Option<(String, Option<String>)>> {
        let text = self.search_words.with(|db| {
            db.query_row(
                "SELECT text FROM words JOIN conversation USING(n) WHERE session=?1 AND updated=?2",
                params![id, updated as i64],
                |row| row.get(0),
            )
            .optional()
        })?;
        Ok(text.map(|text| {
            let previous = self
                .search_words
                .previous
                .lock()
                .unwrap()
                .remove(id)
                .and_then(|(revision, was)| (Some(revision) == base).then_some(was));
            (text, previous)
        }))
    }
}

/// Open on the blocking pool. An invalid file starts with no receipt.
pub fn open(path: &Path) -> io::Result<Connection> {
    let extra = "
        CREATE TABLE header (session TEXT PRIMARY KEY, title TEXT NOT NULL, parent TEXT NOT NULL, digest TEXT NOT NULL);
        CREATE TABLE receipt (id INTEGER PRIMARY KEY CHECK (id=1), revision TEXT NOT NULL, complete INTEGER NOT NULL, since INTEGER NOT NULL);
    ";
    let db = sqlite::open_derived(path, Duration::from_secs(5), index::VERSION, &format!("{}{extra}", index::SCHEMA))
        .map_err(io::Error::other)?;
    // Additive so a transfer already in progress can continue from its last receipt.
    db.execute_batch("CREATE TABLE IF NOT EXISTS refused (session TEXT PRIMARY KEY, updated INTEGER NOT NULL)")
        .map_err(io::Error::other)?;
    Ok(db)
}

pub fn headers(db: &Connection) -> rusqlite::Result<Vec<Header>> {
    db.prepare("SELECT session,updated,title,parent FROM conversation JOIN header USING(session)")?
        .query_map([], |row| {
            Ok(Header {
                id: row.get(0)?,
                updated: row.get::<_, i64>(1)? as u64,
                title: row.get(2)?,
                parent: row.get(3)?,
            })
        })?
        .collect()
}

pub fn put(db: &Connection, header: &Header, text: &str, digest: &str) -> rusqlite::Result<()> {
    if !sessions::valid_id(&header.id)
        || !header.parent.is_empty() && !sessions::valid_id(&header.parent)
        || text.chars().count() > search::MOST_TEXT
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    index::save_row(db, &header.id, header.updated, text)?;
    db.execute(
        "INSERT OR REPLACE INTO header VALUES (?1,?2,?3,?4)",
        params![header.id, header.title, header.parent, digest],
    )?;
    Ok(())
}

pub fn remove(db: &Connection, gone: &[String]) -> rusqlite::Result<()> {
    index::remove_rows(db, gone)?;
    for id in gone {
        db.execute("DELETE FROM header WHERE session=?1", [id])?;
    }
    Ok(())
}

/// Same order and one hit per top-level conversation as a live search.
pub fn find(db: &Connection, headers: &[Header], words: &str, limit: usize) -> rusqlite::Result<SearchFound> {
    let listed: Vec<_> =
        headers.iter().map(|h| Listed { id: &h.id, parent: &h.parent, updated: h.updated, hidden: false }).collect();
    let wanted = search::fold(words);
    let kept = index::all(db)?;
    let likely = index::likely(db, &wanted)?;
    let mut found = SearchFound::default();
    for (top, children) in search::searched(&listed) {
        for at in [top].into_iter().chain(children) {
            let id = listed[at].id;
            let Some(row) = kept.get(id) else {
                found.incomplete = true;
                continue;
            };
            if likely.as_ref().is_some_and(|likely| !likely.contains(&row.n)) {
                continue;
            }
            let Some(text) = index::text(db, id, row.n)? else {
                found.incomplete = true;
                continue;
            };
            if let Some(snippet) = search::around(&text, &wanted) {
                found.results.push(SearchResult {
                    session: listed[top].id.into(),
                    info: headers[top].brief(),
                    snippet,
                    subagent: (at != top).then(|| headers[at].brief()),
                    computer: None,
                });
                break;
            }
        }
        if found.results.len() == limit {
            break;
        }
    }
    Ok(found)
}
