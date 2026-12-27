//! Ends what only ever grows: logs, and small files left behind for each message, removal or session.

use crate::{files, locks::try_file_lock};
use serde_json::Value;
use std::{fs, io::{self, Read, Seek, SeekFrom}, path::Path, time::{Duration, SystemTime}};

/// Logs of Kuvo's own processes, which only add to them.
const LOGS: [&str; 4] = ["run/serve.log", "run/keeper.log", "run/keeper-updates.log", "run/agents/hold/lifecycle.log"];
/// A log starts again past this. As much of it stays beside it, in `<log>.1`.
const LOG_LIMIT: u64 = 1024 * 1024;

/// An answer or a removal that's asked about again comes well before.
const KEPT_FOR: Duration = Duration::from_secs(60 * 24 * 3600);
/// What was decided for a change or a message between your computers. One that comes again, from a
/// computer that was off meanwhile, still finds its answer.
const DECIDED: [&str; 5] = ["mutations", "forward-origins", "message-receipts", "submissions", "accepted"];
const DECIDED_FOR: Duration = Duration::from_secs(365 * 24 * 3600);

pub fn all(home: &Path) -> io::Result<()> {
    let run = home.join("run");
    let logs = LOGS.map(|log| shorten(&home.join(log)));
    let since = |kept| SystemTime::now().checked_sub(kept).unwrap_or(SystemTime::UNIX_EPOCH);
    let (before, year) = (since(KEPT_FOR), since(DECIDED_FOR));
    let json = |file: &Path| files::read(file).ok().flatten().and_then(|kept| serde_json::from_slice::<Value>(&kept).ok());
    let decided = DECIDED.map(|folder| remove_old(&run.join("owned-data").join(folder), year, |file| has_extension(file, &["json"])));
    let old = [
        remove_old(&run.join("replies"), before, |file| has_extension(file, &["answered", "lock"])),
        remove_old(&run.join("queue-removals/spent"), before, |_| true),
        // (One that isn't complete still waits to be.)
        remove_old(&run.join("queue-removals"), before, |file| has_extension(file, &["json"])
            && json(file).is_some_and(|kept| kept["complete"] == true)),
        remove_old(&run.join("owned-data/edit-outbox"), year, |file| has_extension(file, &["json"])
            && json(file).is_some_and(|kept| kept["queuedEdit"].is_null())),
        readers(&home.join("agents/sessions")),
    ];
    logs.into_iter().chain(old).chain(decided).collect()
}

/// Keeps the end of a log that's past its limit beside it, and empties it where it is: whoever adds
/// to it goes on in the same file.
fn shorten(log: &Path) -> io::Result<()> {
    let mut file = match fs::OpenOptions::new().read(true).write(true).open(log) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let length = file.metadata()?.len();
    if length <= LOG_LIMIT { return Ok(()); }
    file.seek(SeekFrom::Start(length - LOG_LIMIT))?;
    let mut end = Vec::new();
    file.read_to_end(&mut end)?;
    let from = end.iter().position(|byte| *byte == b'\n').map_or(0, |line| line + 1);
    let mut beside = log.as_os_str().to_owned();
    beside.push(".1");
    files::write_atomic_unflushed(Path::new(&beside), &end[from..])?;
    file.set_len(0)
}

fn has_extension(file: &Path, extensions: &[&str]) -> bool {
    file.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extensions.contains(&extension))
}

fn remove_old(folder: &Path, before: SystemTime, goes: impl Fn(&Path) -> bool) -> io::Result<()> {
    for file in files_in(folder)? {
        let (path, found) = (file.path(), file.metadata());
        if found.is_ok_and(|found| found.is_file() && found.modified().is_ok_and(|at| at < before)) && goes(&path) {
            remove(&path)?;
        }
    }
    Ok(())
}

/// The lock readers of a session's messages share goes with the session.
fn readers(sessions: &Path) -> io::Result<()> {
    for file in files_in(&sessions.join(".transcript-readers"))? {
        if !sessions.join(file.file_name()).try_exists()? && let Ok(_alone) = try_file_lock(&file.path()) {
            remove(&file.path())?;
        }
    }
    Ok(())
}

fn files_in(folder: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::read_dir(folder) {
        Ok(entries) => entries.collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_long_log_starts_again_where_its_writer_is_and_its_end_stays_beside_it() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("run/serve.log");
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        let mut writer = fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
        writer.write_all(b"short\n").unwrap();
        all(home.path()).unwrap();
        assert_eq!(fs::read(&log).unwrap(), b"short\n");
        for line in 0..200_000 { writeln!(writer, "line {line}").unwrap(); }
        all(home.path()).unwrap();
        writeln!(writer, "after").unwrap();
        assert_eq!(fs::read(&log).unwrap(), b"after\n");
        let beside = fs::read_to_string(home.path().join("run/serve.log.1")).unwrap();
        assert!(beside.len() as u64 <= LOG_LIMIT && beside.starts_with("line ") && beside.ends_with("line 199999\n"));
    }

    #[test]
    fn what_was_left_for_each_answer_removal_and_session_ends_and_what_waits_stays() {
        let home = tempfile::tempdir().unwrap();
        let write = |file: &str, words: &str, days: u64| {
            let path = home.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, words).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(days * 24 * 3600)).unwrap();
        };
        let goes = [
            ("run/replies/ltr_a.answered", ""), ("run/replies/ltr_a.consume.lock", ""), ("run/queue-removals/spent/old", ""),
            ("run/queue-removals/done.json", r#"{"complete":true}"#), ("agents/sessions/.transcript-readers/ses_gone", ""),
        ];
        let stays = [
            ("run/replies/ltr_a.json", "{}"), ("run/queue-removals/waits.json", r#"{"complete":false}"#),
            ("agents/sessions/.transcript-readers/ses_here", ""), ("agents/sessions/ses_here/session.json", "{}"),
        ];
        for (file, words) in goes.iter().chain(&stays) { write(file, words, 61); }
        write("run/owned-data/mutations/old.json", "{}", 366);
        write("run/owned-data/mutations/later.json", "{}", 364);
        write("run/owned-data/edit-outbox/settled.json", r#"{"receipt":{}}"#, 366);
        write("run/owned-data/edit-outbox/waits.json", r#"{"receipt":{},"queuedEdit":{}}"#, 366);
        write("run/replies/ltr_b.answered", "", 59);
        write("agents/sessions/.transcript-readers/ses_read", "", 61);
        let read = crate::locks::try_shared_file_lock(&home.path().join("agents/sessions/.transcript-readers/ses_read")).unwrap();
        all(home.path()).unwrap();
        for (file, _) in goes { assert!(!home.path().join(file).exists(), "{file} goes"); }
        for (file, _) in stays { assert!(home.path().join(file).exists(), "{file} stays"); }
        assert!(home.path().join("run/replies/ltr_b.answered").exists());
        assert_eq!(["mutations/old", "mutations/later", "edit-outbox/settled", "edit-outbox/waits"]
            .map(|file| home.path().join(format!("run/owned-data/{file}.json")).exists()), [false, true, false, true]);
        assert!(home.path().join("agents/sessions/.transcript-readers/ses_read").exists(), "it's being read");
        drop(read);
        all(home.path()).unwrap();
        assert!(!home.path().join("agents/sessions/.transcript-readers/ses_read").exists());
    }
}
