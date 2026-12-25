//! BETA ONLY: goes, with what calls it, before 0.8.0 is out. The betas kept each of these in a
//! file of its own (`run/draft-receipts/`, `run/prompt-receipts/`). While an update is on trial
//! they're still written, and only they, so the beta it may go back to knows what was sent. After
//! it they're taken into the database a few at a time.

use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::{
    files, kuvo_updates::on_trial,
    messages::{Messages, done::{self, Made, Row}},
    now_ms,
    sqlite::Error,
};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::Of;
use crate::{Engine, typed};

const BATCH: usize = 64;
/// The most one batch reads: the betas also kept a message's pictures in them.
const BATCH_BYTES: usize = 8 << 20;
/// After the box starts, and again while an update is on trial.
const FIRST: Duration = Duration::from_secs(10);

fn folder(home: &Path, of: Of) -> PathBuf {
    home.join(match of {
        Of::Draft => "run/draft-receipts",
        Of::Send => "run/prompt-receipts",
    })
}

fn file(home: &Path, of: Of, key: &str) -> PathBuf {
    folder(home, of).join(format!("{key}.json"))
}

fn row(of: Of, bytes: &[u8]) -> io::Result<Row> {
    let mut saved: Value = serde_json::from_slice(bytes)?;
    if saved["formatVersion"] != 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsupported receipt format."));
    }
    let answered = |digest, answer| Row { digest, progress: None, answer: Some(answer), at: Some(now_ms()) };
    let begun = |digest, begun| Row { digest, progress: Some(begun), answer: None, at: None };
    if of == Of::Draft {
        let outcome = saved["outcome"].take();
        let digest = match saved["digest"].as_str() {
            Some(digest) => digest.to_owned(),
            None => typed::Begun::digest(&serde_json::from_value(saved.clone())?),
        };
        return Ok(if outcome.is_null() {
            begun(Some(digest), saved)
        } else {
            let text = saved["draft"]["text"].as_str().unwrap_or_default();
            answered(Some(digest), typed::kept_answer(outcome, text, &saved["from"]))
        });
    }
    let (request, mut answer) = (saved["request"].take(), saved["answer"].take());
    Ok(if answer.is_null() {
        begun(None, request)
    } else {
        if request["undo"] == true {
            answer["undo"] = json!(true);
        }
        answered(None, answer)
    })
}

pub(super) fn find(db: &Connection, home: &Path, of: Of, key: &str) -> Result<Option<Row>, Error> {
    let known = done::find(db, of.kind(), key)?;
    if known.as_ref().is_some_and(|row| row.at.is_some()) {
        return Ok(known);
    }
    let filed = files::read(&file(home, of, key))?.map(|bytes| row(of, &bytes)).transpose()?;
    Ok(filed.or(known))
}

/// Whether it's kept in its file for now.
pub(super) fn write(home: &Path, of: Of, key: &str, begun: &Value, answer: Option<&Value>) -> Result<bool, Error> {
    if !on_trial(home) {
        return Ok(false);
    }
    let saved = match of {
        Of::Draft => {
            let mut saved = begun.clone();
            saved["formatVersion"] = json!(1);
            // (That beta compares the draft and gives this answer as they are.)
            saved["outcome"] = json!(answer.map(|answer| typed::given_answer(answer["outcome"].clone(), begun["draft"]["text"].as_str().unwrap_or_default())));
            saved
        }
        Of::Send => match answer {
            Some(answer) => json!({ "formatVersion": 1, "request": begun, "answer": answer }),
            None => json!({ "formatVersion": 1, "request": begun }),
        },
    };
    files::write_atomic(&file(home, of, key), saved.to_string().as_bytes())?;
    Ok(true)
}

pub(super) fn remove(home: &Path, of: Of, key: &str) -> Result<(), Error> {
    Ok(files::remove_file_synced(&file(home, of, key))?)
}

/// Takes in what's in the files. It rests twenty times as long as each batch took, so it never
/// keeps a disk or a processor busy.
pub(crate) fn take_in(engine: &Engine) {
    let home = engine.home.clone();
    tokio::spawn(async move {
        timer_fires::sleep(Timer::ReceiptsTakenInRest, FIRST).await;
        while on_trial(&home) {
            timer_fires::sleep(Timer::ReceiptsTakenInRest, FIRST).await;
        }
        for of in [Of::Draft, Of::Send] {
            if let Err(error) = take_all(&home, of).await {
                eprintln!("Taking in the records of sent messages in {}: {error}", folder(&home, of).display());
            }
        }
    });
}

async fn take_all(home: &Path, of: Of) -> io::Result<()> {
    let messages = Messages::of(home);
    let listed = folder(home, of);
    let mut left = tokio::task::spawn_blocking(move || records(&listed)).await??;
    while !left.is_empty() {
        let began = Instant::now();
        let messages = messages.clone();
        left = tokio::task::spawn_blocking(move || {
            let rows = batch(of, &mut left);
            messages.change_blocking(move |db| {
                for (path, key, row) in &rows {
                    // (One that's gone was taken back meanwhile.)
                    if !path.try_exists()? {
                        continue;
                    }
                    match (&row.answer, &row.progress) {
                        (Some(answer), _) => done::answer(db, of.kind(), key, row.digest.as_deref(), answer, now_ms(), Made::Lately)?,
                        (None, Some(begun)) => done::begin(db, of.kind(), key, row.digest.as_deref(), begun, Made::Lately)?,
                        (None, None) => {}
                    }
                }
                Ok(rows)
            })?.iter().try_for_each(|(path, ..)| files::remove_file_synced(path))?;
            io::Result::Ok(left)
        })
        .await??;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("receipts-taken-in");
        let rest = (began.elapsed() * 20).clamp(Duration::from_millis(250), Duration::from_secs(60));
        timer_fires::sleep(Timer::ReceiptsTakenInRest, rest).await;
    }
    // (Not with one in it that can't be read.)
    let _ = tokio::fs::remove_dir(folder(home, of)).await;
    Ok(())
}

fn records(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut records = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "json") {
            records.push(path);
        }
    }
    Ok(records)
}

/// The next few of `left`. One that can't be read is left as it is.
fn batch(of: Of, left: &mut Vec<PathBuf>) -> Vec<(PathBuf, String, Row)> {
    let (mut read, mut rows) = (0, Vec::new());
    while rows.len() < BATCH && read < BATCH_BYTES {
        let Some(path) = left.pop() else { break };
        let Ok(Some(bytes)) = files::read(&path) else { continue };
        read += bytes.len();
        let Some(key) = path.file_stem().and_then(|name| name.to_str()).map(str::to_owned) else { continue };
        match row(of, &bytes) {
            Ok(row) => rows.push((path, key, row)),
            Err(error) => eprintln!("A record of a sent message can't be read ({}): {error}", path.display()),
        }
    }
    rows
}
