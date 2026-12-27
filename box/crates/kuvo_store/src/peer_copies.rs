//! Copies of what another computer has, in its own folder (`run/peers/<key>/copies.db`), each by its
//! rows (`by_rows`): one that comes again saves only what changed in it. The folder goes with the
//! computer. One that can't be read any more is asked for again.

use crate::{by_rows::{Rows, apart, value}, sqlite::{self, Error}};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use std::{io, path::{Path, PathBuf}, time::Duration};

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
        self::field(&self.0, name, field)
    }

    pub fn read(&self, name: &str) -> Result<Option<Value>, Error> {
        Ok(value(&rows(&self.0, name)?)?)
    }

    /// COMPAT(2027-03-11): the copy `name` that 0.7.2 and the betas of 0.8.0 kept in `old`, taken in
    /// where there's none yet, or that version made a later one after an update went back. Goes
    /// with `replaced`.
    pub fn take_in(&mut self, name: &str, old: &Path, latest: Option<(&str, usize)>) -> Result<(), Error> {
        let file = match std::fs::metadata(old) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            file => file?,
        };
        // (A damaged one is as none, as it was.)
        let Ok(copy) = serde_json::from_slice::<Value>(&std::fs::read(old)?) else { return Ok(()) };
        let Some(at) = copy["at"].as_i64() else { return Ok(()) };
        let came = file.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |at| at.as_millis() as i64);
        self.keep_from(name, &copy, came, latest, Some(at))
    }

    /// COMPAT(2027-03-11): keeps `copy`, of `at`, unless the one that's here is as late.
    pub fn keep_later(&mut self, name: &str, copy: &Value, at: i64) -> Result<(), Error> {
        self.keep_from(name, copy, crate::now_ms() as i64, None, Some(at))
    }

    /// Keeps `copy` in place of the one before. With `latest`, only so many of those whose name
    /// starts so stay, the last to come.
    pub fn keep(&mut self, name: &str, copy: &Value, latest: Option<(&str, usize)>) -> Result<(), Error> {
        self.keep_from(name, copy, crate::now_ms() as i64, latest, None)
    }

    /// With `over`, only over one from before then.
    fn keep_from(&mut self, name: &str, copy: &Value, came: i64, latest: Option<(&str, usize)>, over: Option<i64>) -> Result<(), Error> {
        let transaction = self.0.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(over) = over && at(&transaction, name)?.is_some_and(|kept| kept >= over) { return Ok(()); }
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
            .execute(params![name, came])?;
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

/// The Library's name among the copies, and what a conversation's begins with.
pub const LIBRARY: &str = "library";
pub const CONVERSATION: &str = "conversation/";
pub const CONVERSATIONS: usize = 64;
/// COMPAT(2027-03-11): the files of the earlier versions, in the same folder.
const OLD_LIBRARY: &str = "library-v1.json";
const OLD_CONVERSATIONS: &str = "conversations";
const OLD_ARCHIVE: [&str; 2] = ["archives-v1.json", "archives-changes-v1.jsonl"];

/// The copy `name` in `folder`, from an earlier version's file where that's the one there is.
pub fn read(folder: &Path, name: &str) -> Option<Value> {
    let old = folder.join(match name.strip_prefix(CONVERSATION) {
        Some(session) => format!("{OLD_CONVERSATIONS}/{session}.json"),
        None => OLD_LIBRARY.to_owned(),
    });
    if !old.is_file() { return PeerCopies::kept(folder)?.read(name).ok()?; }
    let latest = name.starts_with(CONVERSATION).then_some((CONVERSATION, CONVERSATIONS));
    let taken = PeerCopies::open(folder).and_then(|mut copies| { copies.take_in(name, &old, latest)?; copies.read(name) });
    // (One that can't be taken in now, as on a full disk, or that 64 newer ones left out.)
    taken.ok().flatten().or_else(|| serde_json::from_slice(&std::fs::read(&old).ok()?).ok())
}

/// COMPAT(2027-03-11): takes in the earlier versions' files in `folder` and removes each once it's here
/// and on the disk. The archive's is taken in as it's first read (`kuvo_peers`), and goes once it is.
pub(crate) fn take_in_all(folder: &Path) -> io::Result<()> {
    let conversations = folder.join(OLD_CONVERSATIONS);
    let old: Vec<_> = match std::fs::read_dir(&conversations) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        files => files?.map(|file| Ok(file?.path())).collect::<io::Result<_>>()?,
    };
    let library = folder.join(OLD_LIBRARY);
    let archive = OLD_ARCHIVE.map(|file| folder.join(file));
    if ![&conversations, &library].into_iter().chain(&archive).any(|old| old.exists()) { return Ok(()); }
    let mut copies = PeerCopies::open(folder).map_err(io::Error::other)?;
    // (One that can't be read stays, and the rest goes all the same.)
    let (mut done, mut failed) = (Vec::new(), None);
    let mut take = |name: &str, file: PathBuf, latest| match copies.take_in(name, &file, latest) {
        Ok(()) => done.push(file),
        Err(error) => drop(failed.get_or_insert_with(|| io::Error::other(format!("{}: {error}", file.display())))),
    };
    for file in old {
        let session = file.file_name().and_then(|name| name.to_str()?.strip_suffix(".json")).map(str::to_owned);
        // (What isn't a conversation there was only on its way to be one.)
        let Some(session) = session else { continue };
        take(&format!("{CONVERSATION}{session}"), file, Some((CONVERSATION, CONVERSATIONS)));
    }
    if library.exists() { take(LIBRARY, library, None); }
    if failed.is_none() && conversations.exists() { done.push(conversations); }
    let kept = at(&copies.0, ARCHIVE).map_err(io::Error::other)?;
    if old_archive(&archive)?.is_none_or(|old| kept.is_some_and(|kept| kept >= old)) {
        done.extend(archive.into_iter().filter(|file| file.exists()));
    }
    // (What's saved here reaches the disk only as its log is folded into it.)
    if !done.is_empty() && !sqlite::empty_log(&copies.0).map_err(io::Error::other)? {
        return Err(io::Error::other("Another computer's copies are being read, so the earlier ones stay for now."));
    }
    done.iter().try_for_each(|old| crate::files::remove_tree_synced(old))?;
    failed.map_or(Ok(()), Err)
}

/// When an earlier version's archive is from, by its last change. None: there's nothing in it to read.
fn old_archive([whole, changes]: &[PathBuf; 2]) -> io::Result<Option<i64>> {
    let read = |file: &Path| match std::fs::read(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    };
    let said = |json: &[u8]| serde_json::from_slice::<Value>(json).ok()?["at"].as_i64();
    let Some(first) = said(&read(whole)?) else { return Ok(None) };
    Ok(read(changes)?.split(|byte| *byte == b'\n').filter_map(said).chain([first]).max())
}

/// The archive's name among the copies.
pub const ARCHIVE: &str = "archive";

fn field(db: &Connection, name: &str, field: &str) -> Result<Option<Value>, Error> {
    let json: Option<String> = db.prepare_cached("SELECT json FROM line WHERE name = ?1 AND part = '' AND key = ?2")?
        .query_row([name, field], |row| row.get(0)).optional()?;
    Ok(json.map(|json| serde_json::from_str(&json)).transpose().map_err(std::io::Error::from)?)
}

/// When the copy `name` is from.
fn at(db: &Connection, name: &str) -> Result<Option<i64>, Error> {
    Ok(field(db, name, "at")?.and_then(|at| at.as_i64()))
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

    fn simultaneous_copies(prepare: impl Fn(&Path)) {
        const WRITERS: usize = 8;
        for _ in 0..12 {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path();
            prepare(&path.join(FILE));
            let start = std::sync::Barrier::new(WRITERS);
            std::thread::scope(|scope| {
                let start = &start;
                for n in 0..WRITERS {
                    scope.spawn(move || {
                        start.wait();
                        let mut copies = PeerCopies::open(path).unwrap();
                        copies.keep(&format!("conversation/{n}"), &json!({"at": n}), None).unwrap();
                    });
                }
            });
            let copies = PeerCopies::kept(path).unwrap();
            for n in 0..WRITERS {
                assert_eq!(copies.read(&format!("conversation/{n}")).unwrap(), Some(json!({"at": n})));
            }
        }
    }

    #[test]
    fn simultaneous_first_copies_all_stay() {
        simultaneous_copies(|_| {});
    }

    #[test]
    fn simultaneous_first_copies_replace_an_old_database_once() {
        simultaneous_copies(|path| {
            Connection::open(path).unwrap().execute_batch("CREATE TABLE copy (old TEXT); PRAGMA user_version=0;").unwrap();
        });
    }

    #[test]
    fn simultaneous_first_copies_replace_a_damaged_database_once() {
        simultaneous_copies(|path| std::fs::write(path, "damaged").unwrap());
    }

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

    #[test]
    fn what_an_earlier_version_kept_is_there_at_once_and_its_files_go_only_once_its_taken_in() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        let write = |file: &str, value: Value| {
            std::fs::create_dir_all(folder.join(file).parent().unwrap()).unwrap();
            std::fs::write(folder.join(file), value.to_string()).unwrap();
        };
        let page = json!({"at": 5, "data": [{"id": "msg_a"}]});
        write("conversations/ses_a.json", page.clone());
        write("conversations/ses_b.json", page.clone());
        write("library-v1.json", json!({"at": 7, "seen": 8, "items": [{"id": "it"}]}));
        write("archives-v1.json", json!({"at": 7, "seen": 8, "groups": []}));
        assert_eq!(read(folder, "conversation/ses_a"), Some(page.clone()));
        assert_eq!(read(folder, LIBRARY).unwrap()["items"][0]["id"], "it");
        assert!(folder.join("conversations/ses_a.json").exists(), "the version before still finds it");
        // A newer one that came since stays.
        PeerCopies::open(folder).unwrap().keep("conversation/ses_a", &json!({"at": 9, "data": []}), None).unwrap();

        take_in_all(folder).unwrap();
        assert_eq!(read(folder, "conversation/ses_a").unwrap()["at"], 9);
        assert_eq!(read(folder, "conversation/ses_b"), Some(page));
        assert_eq!(read(folder, LIBRARY).unwrap()["at"], 7);
        assert!(!folder.join("conversations").exists() && !folder.join("library-v1.json").exists());
        assert!(folder.join("archives-v1.json").exists(), "nothing took it in yet");
        // One that's here is from before the last change to that file.
        PeerCopies::open(folder).unwrap().keep(ARCHIVE, &json!({"at": 8}), None).unwrap();
        std::fs::write(folder.join("archives-changes-v1.jsonl"), "{\"at\":9}\n").unwrap();
        take_in_all(folder).unwrap();
        assert!(folder.join("archives-v1.json").exists() && folder.join("archives-changes-v1.jsonl").exists());
        PeerCopies::open(folder).unwrap().keep(ARCHIVE, &json!({"at": 9}), None).unwrap();
        // While something reads it, what's saved may not be on the disk yet.
        let reader = PeerCopies::open(folder).unwrap();
        PeerCopies::open(folder).unwrap().keep(LIBRARY, &json!({"at": 7, "items": []}), None).unwrap();
        reader.0.execute_batch("BEGIN; SELECT * FROM copy;").unwrap();
        PeerCopies::open(folder).unwrap().keep(LIBRARY, &json!({"at": 8, "items": []}), None).unwrap();
        assert!(take_in_all(folder).is_err());
        assert!(folder.join("archives-v1.json").exists());
        reader.0.execute_batch("COMMIT").unwrap();
        take_in_all(folder).unwrap();
        assert!(!folder.join("archives-v1.json").exists() && !folder.join("archives-changes-v1.jsonl").exists());
    }

    #[test]
    fn an_earlier_conversation_that_cant_be_read_stays_alone() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        // (A folder where its file goes: it can't be read, whoever asks.)
        std::fs::create_dir_all(folder.join("conversations/ses_b.json")).unwrap();
        for session in ["ses_a", "ses_c"] {
            std::fs::write(folder.join(format!("conversations/{session}.json")), json!({"at": 5, "of": session}).to_string()).unwrap();
        }
        std::fs::write(folder.join("library-v1.json"), json!({"at": 7}).to_string()).unwrap();
        for _ in 0..2 {
            let error = take_in_all(folder).unwrap_err().to_string();
            assert!(error.contains("ses_b.json"), "{error}");
            let left: Vec<_> = std::fs::read_dir(folder.join("conversations")).unwrap().map(|file| file.unwrap().file_name()).collect();
            assert_eq!(left, ["ses_b.json"]);
            assert!(!folder.join("library-v1.json").exists());
        }
        for session in ["ses_a", "ses_c"] { assert_eq!(read(folder, &format!("conversation/{session}")).unwrap()["of"], session); }
        assert_eq!(read(folder, LIBRARY).unwrap()["at"], 7);
        std::fs::remove_dir(folder.join("conversations/ses_b.json")).unwrap();
        take_in_all(folder).unwrap();
        assert!(!folder.join("conversations").exists());
    }

    /// Another took a later one in since the old one was looked at.
    #[test]
    fn an_older_copy_never_goes_over_a_later_one() {
        let folder = tempfile::tempdir().unwrap();
        let mut copies = PeerCopies::open(folder.path()).unwrap();
        copies.keep(ARCHIVE, &json!({"at": 9}), None).unwrap();
        for at in [8, 9] { copies.keep_later(ARCHIVE, &json!({"at": at, "old": true}), at).unwrap(); }
        assert_eq!(copies.read(ARCHIVE).unwrap(), Some(json!({"at": 9})));
        copies.keep_later(ARCHIVE, &json!({"at": 10}), 10).unwrap();
        assert_eq!(copies.read(ARCHIVE).unwrap(), Some(json!({"at": 10})));
    }
}
