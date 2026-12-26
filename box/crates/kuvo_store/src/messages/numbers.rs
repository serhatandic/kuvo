//! The numbers of the mail between a person's computers (`kuvo_peers::relay::door` has the rules):
//! how far this computer's own may have got, and the last it heard from each other one. Rows in
//! `state`, one for each, so one that changes writes only itself.
use super::{Error, set_state, state};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

const SAID: &str = "mail-said";
const HEARD: &str = "mail-heard:";
/// What sorts right after every name that starts with `HEARD`.
const PAST_HEARD: &str = "mail-heard;";
/// A computer that left keeps its row, as it may come back with its key, but not without end.
const KEPT: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heard {
    pub n: u64,
    /// The latest its mail was dated (a day from now at most; undated mail as it came), for one that goes back to a version without numbers.
    #[serde(default)]
    pub at: i64,
    /// It went back to such a version.
    #[serde(default)]
    pub unnumbered: bool,
}

/// What was kept: this computer's own number, and each other computer's by its key.
pub fn all(db: &Connection) -> Result<(u64, Vec<(String, Heard)>), Error> {
    let mut heard: Vec<(String, Heard)> = Vec::new();
    let mut rows = db.prepare("SELECT name, json FROM state WHERE name >= ?1 AND name < ?2")?;
    let mut rows = rows.query([HEARD, PAST_HEARD])?;
    while let Some(row) = rows.next()? {
        let (name, json): (String, String) = (row.get(0)?, row.get(1)?);
        if let Ok(row) = serde_json::from_str(&json) {
            heard.push((name[HEARD.len()..].to_owned(), row));
        }
    }
    heard.sort_by_key(|(_, heard)| std::cmp::Reverse(heard.n));
    for (key, _) in heard.split_off(heard.len().min(KEPT)) {
        db.execute("DELETE FROM state WHERE name = ?1", [format!("{HEARD}{key}")])?;
    }
    Ok((said(db)?, heard))
}

fn said(db: &Connection) -> Result<u64, Error> {
    Ok(state(db, SAID)?.and_then(|n| n.parse().ok()).unwrap_or(0))
}

/// Before any number up to `ahead` is used.
pub fn keep_ahead(db: &Connection, ahead: u64) -> Result<(), Error> {
    if said(db)? < ahead { set_state(db, SAID, &ahead.to_string())?; }
    Ok(())
}

/// The last number used, as Kuvo stops.
pub fn keep_said(db: &Connection, last: u64) -> Result<(), Error> {
    set_state(db, SAID, &last.to_string())
}

pub fn keep_heard(db: &Connection, key: &str, heard: Heard) -> Result<(), Error> {
    set_state(db, &format!("{HEARD}{key}"), &serde_json::json!(heard).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_computer_has_a_row_and_only_the_newest_thousand_stay() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE state (name TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;").unwrap();
        set_state(&db, "files-read", "{}").unwrap();
        assert_eq!(all(&db).unwrap(), (0, vec![]));
        for n in 1..=1002 { keep_heard(&db, &format!("key{n}"), Heard { n, at: 7, unnumbered: false }).unwrap(); }
        let (_, heard) = all(&db).unwrap();
        assert_eq!((heard.len(), heard[0].clone()), (1000, ("key1002".into(), Heard { n: 1002, at: 7, unnumbered: false })));
        assert_eq!(db.query_row("SELECT count(*) FROM state", [], |row| row.get::<_, i64>(0)).unwrap(), 1001);
        keep_ahead(&db, 50).unwrap();
        keep_ahead(&db, 40).unwrap();
        assert_eq!(all(&db).unwrap().0, 50, "never lower while it runs");
        keep_said(&db, 41).unwrap();
        assert_eq!(all(&db).unwrap().0, 41);
    }
}
