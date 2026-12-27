//! COMPAT(2027-03-11): what 0.7.2 and the betas of 0.8.0 kept: the whole list in `lists/sessions.json`,
//! and from beta 1 on what changed since it in `lists/sessions-v1.sqlite`. Read while there's no
//! list of today's, for which sessions stopped on an error, and left as it is until the update is
//! confirmed. Goes with `replaced.rs`.
use super::{BUSY, Error};
use rusqlite::OptionalExtension;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, time::UNIX_EPOCH};

const LIST: &str = "lists/sessions.json";
const CHANGES: &str = "lists/sessions-v1.sqlite";

/// Tells the old list apart from one an earlier Kuvo writes after an update went back to it, which
/// saves most changes in the second file alone.
pub(super) fn stamp(run: &Path) -> Option<String> {
    let of = |file: &str| {
        // (Reading the second leaves an empty log beside it.)
        let file = std::fs::metadata(run.join(file)).ok().filter(|file| file.len() > 0)?;
        let at = file.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(format!("{} {}", at.as_nanos(), file.len()))
    };
    let list = of(LIST)?;
    let changes = [CHANGES.to_owned(), format!("{CHANGES}-wal")].map(|file| of(&file).unwrap_or_default());
    Some([&[list][..], &changes].concat().join(","))
}

pub(super) fn read<T>(run: &Path, decode: impl Fn(Value) -> Option<T>, strict: bool) -> Result<Option<T>, Error> {
    let path = run.join(LIST);
    let Some(list) = crate::files::read_state::<Value>(&path)? else { return Ok(None) };
    let changed = match changed(run, &list) {
        Ok(changed) => changed,
        Err(error) if strict && error.temporary() => return Err(error),
        Err(_) => None,
    };
    Ok(match changed {
        // (What changed since may not read: the list before it does.)
        Some(changed) => match decode(changed) {
            None => decode(list),
            read => read,
        },
        None => decode(list),
    })
}

fn changed(run: &Path, list: &Value) -> Result<Option<Value>, Error> {
    let path = run.join(CHANGES);
    match path.symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let mut db = crate::sqlite::open_saved(&path, BUSY)?;
    let tx = db.transaction()?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != 1 {
        return Ok(None);
    }
    let seed = tx.query_row("SELECT base,facts FROM seed WHERE id=1", [], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }).optional()?;
    let Some((base, facts)) = seed else { return Ok(None) };
    let (Some(sessions), true) = (
        list["sessions"].as_object(),
        serde_json::json!([list["epoch"], list["started"], list["seq"]]).to_string() == base,
    ) else { return Ok(None) };
    let mut sessions: BTreeMap<_, _> = sessions.clone().into_iter().collect();
    let mut statement = tx.prepare("SELECT id,facts FROM rows")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        match row.get::<_, Option<String>>(1)? {
            Some(facts) => { sessions.insert(id, serde_json::from_str(&facts)?); }
            None => { sessions.remove(&id); }
        }
    }
    let mut list: Value = serde_json::from_str(&facts)?;
    list["sessions"] = Value::Object(sessions.into_iter().collect());
    Ok(Some(list))
}

#[cfg(test)]
mod tests {
    use super::super::{Writer, read_authoritative};
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    /// The update went back, and that version saved a change only beside its list before it came again.
    #[test]
    fn what_an_earlier_version_changed_beside_its_list_counts_after_it_ran_again() {
        for logged in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let run = home.path();
            std::fs::create_dir_all(run.join("lists")).unwrap();
            let list = json!({"epoch": 1, "started": 2, "seq": 3, "sessions": {"ses_a": {"title": "first"}}});
            std::fs::write(run.join(LIST), list.to_string()).unwrap();
            let earlier = || {
                let db = Connection::open(run.join(CHANGES)).unwrap();
                db.pragma_update(None, "journal_mode", "WAL").unwrap();
                db
            };
            let db = earlier();
            db.execute_batch("CREATE TABLE seed (id INTEGER PRIMARY KEY, base TEXT, facts TEXT); CREATE TABLE rows (id TEXT PRIMARY KEY, facts TEXT); PRAGMA user_version = 1;").unwrap();
            db.execute("INSERT INTO seed VALUES (1, ?1, ?2)", ["[1,2,3]", r#"{"epoch":1,"started":2,"seq":4}"#]).unwrap();
            db.execute("INSERT INTO rows VALUES ('ses_a', ?1)", [r#"{"title":"before"}"#]).unwrap();
            drop(db);
            let title = || read_authoritative(run, Some).unwrap().unwrap()["sessions"]["ses_a"]["title"].clone();
            assert_eq!(title(), "before");

            let mut writer = Writer::open(run).unwrap();
            writer.all(&json!({"seq": 5}), [("ses_a".into(), json!({"title": "today's"}).to_string())]).unwrap();
            drop(writer);
            for _ in 0..3 { assert_eq!(title(), "today's", "reading the earlier files changes nothing"); }
            drop(crate::sqlite::open_index(&run.join(CHANGES), BUSY).unwrap().query_row("SELECT count(*) FROM rows", [], |row| row.get::<_, i64>(0)).unwrap());
            assert_eq!(title(), "today's");

            let db = earlier();
            db.execute("UPDATE rows SET facts = ?1", [r#"{"title":"since"}"#]).unwrap();
            // (Closed, it's in the file itself. Cut off, it's only in the log beside it.)
            let open = logged.then_some(db);
            assert_eq!(title(), "since");
            drop(open);
        }
    }
}
