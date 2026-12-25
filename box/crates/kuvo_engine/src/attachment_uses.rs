//! Whose files each conversation names, kept from when it was last read, so that a deletion reads
//! only those that changed since. All of it is made of the conversations: a file that's missing,
//! damaged or another version's is made again as they're read.

use std::{
    collections::{BTreeSet, HashMap},
    io,
    path::Path,
    time::Duration,
};

use kuvo_store::sqlite;
use rusqlite::{Connection, params};

/// Goes up with any change of `SCHEMA`, `named` or what a conversation's stamp says.
const VERSION: u32 = 1;
const SCHEMA: &str = "CREATE TABLE conversation (session TEXT PRIMARY KEY, stamp TEXT NOT NULL, names TEXT NOT NULL) WITHOUT ROWID;";

pub(crate) struct Uses(Connection);

/// A conversation as it was read: its stamp then, and whose files it names.
pub(crate) type Read = (String, BTreeSet<String>);

impl Uses {
    /// With what's kept of each conversation.
    pub(crate) fn open(home: &Path) -> io::Result<(Self, HashMap<String, Read>)> {
        let file = home.join("agents/attachment-uses.sqlite");
        let open = || {
            let db = sqlite::open_derived(&file, Duration::from_secs(5), VERSION, SCHEMA).map_err(io::Error::other)?;
            let kept = all(&db);
            io::Result::Ok((Self(db), kept))
        };
        let (mut uses, mut kept) = open()?;
        if kept.as_ref().is_err_and(sqlite::is_damaged) {
            drop(uses);
            sqlite::remove_derived(&file)?;
            (uses, kept) = open()?;
        }
        Ok((uses, kept.map_err(io::Error::other)?))
    }

    pub(crate) fn keep(&self, session: &str, stamp: &str, names: &BTreeSet<String>) -> io::Result<()> {
        let names = names.iter().map(String::as_str).collect::<Vec<_>>().join(" ");
        self.0
            .execute("INSERT OR REPLACE INTO conversation VALUES (?1, ?2, ?3)", params![session, stamp, names])
            .map(drop)
            .map_err(io::Error::other)
    }

    pub(crate) fn forget(&self, session: &str) -> io::Result<()> {
        self.0.execute("DELETE FROM conversation WHERE session = ?1", [session]).map(drop).map_err(io::Error::other)
    }
}

fn all(db: &Connection) -> rusqlite::Result<HashMap<String, Read>> {
    let mut rows = db.prepare("SELECT session, stamp, names FROM conversation")?;
    rows.query_map([], |row| {
        let names: String = row.get(2)?;
        Ok((row.get(0)?, (row.get(1)?, names.split_whitespace().map(str::to_owned).collect())))
    })?
    .collect()
}

/// Adds whose files `text` names, in small letters: each conversation with a path or an address in
/// its folder of attachments, however that's written.
pub(crate) fn named(text: &str, names: &mut BTreeSet<String>) {
    const FOLDER: &str = "attachments/";
    let decoded = percent_encoding::percent_decode_str(text).decode_utf8_lossy();
    let mut text = decoded.replace('\\', "/");
    text.make_ascii_lowercase();
    // (A path in text in text has its separators doubled more than once.)
    while text.contains("//") {
        text = text.replace("//", "/");
    }
    for (at, _) in text.match_indices(FOLDER) {
        let name = text[at + FOLDER.len()..].split('/').next().unwrap_or_default();
        if at + FOLDER.len() + name.len() < text.len() && crate::attachments::session_folder(name) && !names.contains(name) {
            names.insert(name.to_owned());
        }
    }
}
