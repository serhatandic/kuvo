//! Once a message is answered, its records (`run/draft-receipts`, `run/prompt-receipts`) are only
//! there to know it again: they keep its id, a digest and its answer, not its words and files a
//! second and third time. Those of an earlier Kuvo are shortened a few at a time.
//!
//! COMPAT(2027-03-11): While an update is on trial they're kept whole, as the Kuvo it may go back
//! to compares a draft with the words it has. That and shortening earlier ones go when no
//! supported upgrade or rollback comes from a Kuvo that kept them whole.

use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::{files, kuvo_updates::on_trial};
use serde::Serialize;

use crate::{Engine, send, typed};

/// The most one batch reads, in files and in bytes.
const BATCH: usize = 64;
const BATCH_BYTES: u64 = 8 << 20;
/// After the box starts, and again while an update is on trial.
const FIRST: Duration = Duration::from_secs(10);
const TRIAL: Duration = Duration::from_secs(10);

type Shorten = fn(&[u8]) -> Option<Vec<u8>>;

/// Saves an answered record: short, or whole while an update is on trial.
pub(crate) async fn save<T: Serialize + Send + 'static>(
    engine: &Engine,
    path: PathBuf,
    record: T,
    shorten: fn(T) -> T,
) -> io::Result<()> {
    let home = engine.home.clone();
    tokio::task::spawn_blocking(move || {
        let record = if on_trial(&home) { record } else { shorten(record) };
        crate::disk::write(&path, &record)
    })
    .await?
}

/// Shortens the records there are. It rests twenty times as long as each batch took, so it never
/// keeps a disk or a processor busy.
pub(crate) fn start(engine: &Engine) {
    let engine = engine.clone();
    tokio::spawn(async move {
        timer_fires::sleep(Timer::ShortReceiptsRest, FIRST).await;
        let folders: [(&str, Shorten); 2] = [
            ("run/draft-receipts", typed::shortened),
            ("run/prompt-receipts", send::shortened),
        ];
        // (Looked through only after the trial, for the ones kept whole during it. The next trial
        // starts with a box of its own.)
        while on_trial(&engine.home) {
            timer_fires::sleep(Timer::ShortReceiptsRest, TRIAL).await;
        }
        for (folder, shorten) in folders {
            if let Err(error) = shorten_all(&engine, engine.home.join(folder), shorten).await {
                eprintln!("Shortening the records of sent messages in {folder}: {error}");
            }
        }
    });
}

async fn shorten_all(engine: &Engine, folder: PathBuf, shorten: Shorten) -> io::Result<()> {
    let listed = folder.clone();
    let mut left = tokio::task::spawn_blocking(move || records(&listed)).await??;
    while !left.is_empty() {
        let began = Instant::now();
        let (folder, writing) = (folder.clone(), engine.receipt_removals.clone());
        left = tokio::task::spawn_blocking(move || {
            // (A record taken away meanwhile must not come back: its message can be sent again.)
            let _writing = writing.lock().unwrap_or_else(|error| error.into_inner());
            match batch(&folder, &mut left, shorten) {
                Err(error) if matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::ReadOnlyFilesystem) => return Err(error),
                // (One that can't be replaced doesn't keep the others whole: it's tried at the next start.)
                Err(error) => eprintln!("Shortening some records of sent messages in {}: {error}", folder.display()),
                Ok(()) => {}
            }
            io::Result::Ok(left)
        })
        .await??;
        #[cfg(debug_assertions)]
        stop_for_test("shortened");
        let rest = (began.elapsed() * 20).clamp(Duration::from_millis(250), Duration::from_secs(60));
        timer_fires::sleep(Timer::ShortReceiptsRest, rest).await;
    }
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

/// Shortens the next few of `left`. One that can't be read is left as it is.
fn batch(folder: &Path, left: &mut Vec<PathBuf>, shorten: Shorten) -> io::Result<()> {
    let (mut read, mut writes) = (0, Vec::new());
    for _ in 0..BATCH {
        let Some(path) = left.pop() else { break };
        let Ok(Some(bytes)) = files::read(&path) else { continue };
        read += bytes.len() as u64;
        if let Some(short) = shorten(&bytes) {
            writes.push((path, short));
        }
        if read >= BATCH_BYTES {
            break;
        }
    }
    if writes.is_empty() {
        return Ok(());
    }
    #[cfg(debug_assertions)]
    held_for_test();
    files::write_atomic_batch(folder, &writes, &[], |_| {})
}

/// Ends this process at a named step of a send, as a crash would, where a test asks for it.
#[cfg(debug_assertions)]
pub(crate) fn stop_for_test(step: &str) {
    if std::env::var_os("KUVO_TEST_SEND_STOP").is_some_and(|asked| asked == step) {
        std::process::abort();
    }
}

/// Holds a batch between its reading and its writing, where a test asks for it: it makes the file
/// `KUVO_TEST_SHORTENING_HELD` names, and goes on once that's gone.
#[cfg(debug_assertions)]
fn held_for_test() {
    if let Some(held) = std::env::var_os("KUVO_TEST_SHORTENING_HELD").map(PathBuf::from) {
        std::fs::write(&held, "").expect("a test's own file");
        while held.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
