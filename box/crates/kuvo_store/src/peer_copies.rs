//! Copies of what another computer has, in its own folder (`run/peers/<key>/copies.db`), each by its
//! rows (`by_rows`): one that comes again saves only what changed in it. The folder goes with the
//! computer. One that can't be read any more is asked for again.

use crate::{by_rows::{Rows, apart, value}, sqlite::{self, Error}};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use std::{path::Path, time::Duration};

const FILE: &str = "copies.db";
const VERSION: u32 = 1;
const SCHEMA: &str = "CREATE TABLE copy (name TEXT PRIMARY KEY, came INTEGER NOT NULL) WITHOUT ROWID;
    CREATE TABLE line (name TEXT NOT NULL, part TEXT NOT NULL, key TEXT NOT NULL, place INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (name, part, key)) WITHOUT ROWID;";
const BUSY: Duration = Duration::from_secs(3);

pub struct PeerCopies(Connection);

impl PeerCopies {
    /// Those in `folder`, none where nothing was kept yet.
    pub fn kept(folder: &Path) -> Option<Self> {
        folder.join(FILE).is_file().then(|| Self::open(folder).ok()).flatten()
    }

    pub fn open(folder: &Path) -> Result<Self, Error> {
        sqlite::open_derived(&folder.join(FILE), BUSY, VERSION, SCHEMA).map(Self)
    }

    /// One field of the copy, without reading the rest.
    pub fn field(&self, name: &str, field: &str) -> Result<Option<Value>, Error> {
        let json: Option<String> = self.0.prepare_cached("SELECT json FROM line WHERE name = ?1 AND part = '' AND key = ?2")?
            .query_row([name, field], |row| row.get(0)).optional()?;
        Ok(json.map(|json| serde_json::from_str(&json)).transpose().map_err(std::io::Error::from)?)
    }

    pub fn read(&self, name: &str) -> Result<Option<Value>, Error> {
        Ok(value(&rows(&self.0, name)?)?)
    }

    /// Keeps `copy` in place of the one before. With `latest`, only so many of those whose name
    /// starts so stay, the last to come.
    pub fn keep(&mut self, name: &str, copy: &Value, latest: Option<(&str, usize)>) -> Result<(), Error> {
        let transaction = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = rows(&transaction, name)?;
        let after = apart(&before, Some(copy));
        for (part, key) in before.keys().filter(|row| !after.contains_key(*row)) {
            transaction.prepare_cached("DELETE FROM line WHERE name = ?1 AND part = ?2 AND key = ?3")?.execute([name, part, key])?;
        }
        for ((part, key), (place, json)) in after.iter().filter(|(row, kept)| before.get(*row) != Some(kept)) {
            transaction.prepare_cached(
                "INSERT INTO line (name, part, key, place, json) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (name, part, key) DO UPDATE SET place = excluded.place, json = excluded.json",
            )?.execute(params![name, part, key, place, json])?;
        }
        transaction.prepare_cached("INSERT INTO copy (name, came) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET came = excluded.came")?
            .execute(params![name, crate::now_ms()])?;
        if let Some((among, most)) = latest {
            let old: Vec<String> = transaction.prepare_cached(
                "SELECT name FROM copy WHERE substr(name, 1, length(?1)) = ?1 AND name <> ?2 ORDER BY came DESC, name LIMIT -1 OFFSET ?3",
            )?.query_map(params![among, name, most.saturating_sub(1) as i64], |row| row.get(0))?.collect::<Result<_, _>>()?;
            for old in old {
                transaction.execute("DELETE FROM line WHERE name = ?1", [&old])?;
                transaction.execute("DELETE FROM copy WHERE name = ?1", [&old])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }
}

fn rows(db: &Connection, name: &str) -> Result<Rows, Error> {
    let mut query = db.prepare_cached("SELECT part, key, place, json FROM line WHERE name = ?1")?;
    let rows = query.query_map([name], |row| Ok(((row.get(0)?, row.get(1)?), (row.get(2)?, row.get(3)?))))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_copy_that_comes_again_saves_what_changed_and_only_the_latest_stay() {
        let folder = tempfile::tempdir().unwrap();
        assert!(PeerCopies::kept(folder.path()).is_none() && !folder.path().join(FILE).exists());
        let mut copies = PeerCopies::open(folder.path()).unwrap();
        let rows: Vec<_> = (0..2000).map(|n| json!({"id": format!("msg_{n}"), "text": "words ".repeat(20)})).collect();
        let mut page = json!({"at": 5, "data": rows, "more": {"b": 1, "a": 2}});
        copies.keep("conversation/ses_a", &page, None).unwrap();
        assert_eq!(copies.read("conversation/ses_a").unwrap().unwrap().to_string(), page.to_string(), "in its order");
        assert_eq!(copies.field("conversation/ses_a", "at").unwrap(), Some(json!(5)));

        let before = copies.0.total_changes();
        page["at"] = json!(6);
        page["data"][1999]["text"] = json!("more words");
        page["data"].as_array_mut().unwrap().push(json!({"id": "msg_new"}));
        copies.keep("conversation/ses_a", &page, None).unwrap();
        assert_eq!(copies.0.total_changes() - before, 4, "the time it's of, two messages, and when it came");
        assert_eq!(copies.read("conversation/ses_a").unwrap().unwrap(), page);

        copies.keep("library", &json!({"items": []}), None).unwrap();
        for n in 0..5 { copies.keep(&format!("conversation/ses_{n}"), &json!({"at": n}), Some(("conversation/", 3))).unwrap(); }
        let names: Vec<String> = copies.0.prepare("SELECT DISTINCT name FROM line ORDER BY name").unwrap()
            .query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(names.len(), 4);
        assert!(names.contains(&"library".into()) && names.contains(&"conversation/ses_4".into()));

        drop(copies);
        std::fs::write(folder.path().join(FILE), "damaged").unwrap();
        assert_eq!(PeerCopies::kept(folder.path()).unwrap().read("library").unwrap(), None);
    }
}
