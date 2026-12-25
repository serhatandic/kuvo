//! COMPAT(2027-02-28): The betas before 0.8.0 kept the list of artifacts as a log
//! (`artifacts/log/*.jsonl`) and an index made of it. This brings the log's entries into the
//! database, and leaves both files as they are for the Kuvo an update may go back to. They go once
//! the update can't be gone back from. Goes in 0.8.1, but for removing them (`let_go`): every
//! beta's computer starts 0.8.0 first, which brings its list as it starts, but one may go on to
//! 0.8.1 before the files went.

use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::format::ObjectFormat;
use serde::Deserialize;
use serde_json::Value;

use super::{
    database::ArtifactDatabase,
    store::{ArtifactHeader, ArtifactStore, StoreError, Version},
};

const TRIAL: Duration = Duration::from_secs(10);
const AWAY: &str = "log.brought";
const FORMAT: ObjectFormat = ObjectFormat::additive("Artifact index");

#[derive(Deserialize)]
struct Entry {
    a: ArtifactHeader,
    v: Option<Version>,
}

/// Bring what the log says into the database, in one transaction: once, and again if a Kuvo the
/// update went back to has added to the log since (an empty one too). A database that was started
/// without the log never takes one in.
pub(super) fn bring(database: &ArtifactDatabase, root: &Path) -> Result<(), StoreError> {
    let trial = root.parent().is_some_and(kuvo_store::kuvo_updates::on_trial);
    let (files, stamp) = log(&root.join("log"))?;
    if files.is_empty() && !trial { return let_go(database, root); }
    let known: bool = database.0.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'brought')", [], |row| row.get(0))?;
    if known {
        if database.0.query_row("SELECT EXISTS (SELECT 1 FROM brought WHERE stamp = ?1)", [&stamp], |row| row.get(0))? {
            if trial { return Ok(()); }
            // (Away in one step: what's left of a log is never taken for a whole one.)
            return if fs::rename(root.join("log"), root.join(AWAY)).is_ok() { let_go(database, root) } else { Ok(()) };
        }
    } else if database.0.query_row("SELECT EXISTS (SELECT 1 FROM artifact)", [], |row| row.get(0))? {
        return Ok(());
    }
    database.write(|database| {
        for file in &files { bring_file(database, file)?; }
        database.0.execute_batch("CREATE TABLE IF NOT EXISTS brought (stamp TEXT NOT NULL); DELETE FROM brought;")?;
        database.0.execute("INSERT INTO brought VALUES (?1)", [&stamp])?;
        Ok(())
    })?;
    // (Give back the space the one large transaction took beside the database.)
    database.0.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

/// Brings the list as Kuvo starts, whether or not anything asks for the artifacts, and removes what
/// the betas kept as soon as the update can't be gone back from.
pub async fn settle(store: ArtifactStore, home: PathBuf) {
    let kept = ["log", AWAY, "index-v1.sqlite"];
    if !kept.iter().any(|name| home.join("artifacts").join(name).exists()) { return; }
    let bring = async || {
        let store = store.clone();
        match tokio::task::spawn_blocking(move || store.bring_beta_log()).await {
            Ok(Err(error)) => eprintln!("Bringing the list of artifacts along: {error}"),
            Err(error) => eprintln!("Bringing the list of artifacts along: {error}"),
            Ok(Ok(())) => {}
        }
    };
    bring().await;
    while kuvo_store::kuvo_updates::on_trial(&home) { timer_fires::sleep(Timer::ArtifactsBetaLog, TRIAL).await; }
    bring().await;
}

/// Remove what the betas kept, once there's no log to bring. What can't go now goes next time.
fn let_go(database: &ArtifactDatabase, root: &Path) -> Result<(), StoreError> {
    database.0.execute_batch("DROP TABLE IF EXISTS brought")?;
    for name in ["index-v1.sqlite", "index-v1.sqlite-wal", "index-v1.sqlite-shm", "tidied-v1.json"] {
        let _ = fs::remove_file(root.join(name));
    }
    let _ = fs::remove_dir(root.join("log"));
    let _ = fs::remove_dir_all(root.join(AWAY));
    Ok(())
}

fn bring_file(database: &ArtifactDatabase, file: &Path) -> Result<(), StoreError> {
    let mut reader = BufReader::new(File::open(file)?);
    let mut line = Vec::new();
    // (A last line without its end was cut off while it was written, and never counted.)
    while { line.clear(); reader.read_until(b'\n', &mut line)? > 0 && line.ends_with(b"\n") } {
        if line.iter().all(u8::is_ascii_whitespace) { continue; }
        let saved: Value = serde_json::from_slice(&line).map_err(io::Error::other)?;
        let entry: Entry = serde_json::from_value(Value::Object(FORMAT.decode(saved)?.fields)).map_err(io::Error::other)?;
        if entry.a.id.is_empty() { return Err(io::Error::from(io::ErrorKind::InvalidData).into()); }
        database.put(&entry.a)?;
        if let Some(version) = &entry.v { database.put_version(&entry.a.id, version)?; }
    }
    Ok(())
}

/// The log's files, oldest first, and what tells whether anything was added to them: their names
/// and sizes, which stay the same when Kuvo's folder moves.
fn log(folder: &Path) -> io::Result<(Vec<PathBuf>, String)> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error),
    };
    let mut files = entries.map(|entry| Ok(entry?.path())).collect::<io::Result<Vec<_>>>()?;
    files.retain(|file| file.extension().is_some_and(|extension| extension == "jsonl"));
    files.sort();
    let mut stamp = String::new();
    for file in &files {
        stamp += &format!("{} {}\n", file.file_name().unwrap_or_default().display(), fs::metadata(file)?.len());
    }
    Ok((files, stamp))
}
