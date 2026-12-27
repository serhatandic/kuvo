//! A file Kuvo itself loads. It has no time limit: it ends once no byte came for a while, twice
//! in a row. What was loaded stays beside it, and the next try goes on from there.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as Plain, OnceLock},
    time::Duration,
};

use futures_util::StreamExt;
use kuvo_store::files::append_unflushed;

use crate::why::Why;

const CONNECT: Duration = Duration::from_secs(15);
/// Tries in a row that bring nothing.
const IN_VAIN: u32 = 2;

/// One at a time for each file: whoever comes second goes on from what the first loaded.
pub(crate) async fn turn(part: &Path) -> tokio::sync::OwnedMutexGuard<()> {
    static TURNS: OnceLock<Plain<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let turn = TURNS
        .get_or_init(Plain::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(part.to_owned())
        .or_default()
        .clone();
    turn.lock_owned().await
}

/// `url` into `part`, going on from what's in it. The caller has its `turn`, checks it and removes it.
pub(crate) async fn load(url: &str, part: &Path, most: u64) -> io::Result<()> {
    load_within(url, part, most, crate::moving::no_bytes()).await
}

async fn load_within(url: &str, part: &Path, most: u64, no_bytes: Duration) -> io::Result<()> {
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT.min(no_bytes))
        .read_timeout(no_bytes)
        .build()
        .map_err(io::Error::other)?;
    let mut in_vain = 0;
    loop {
        let had = size(part);
        let error = match once(&client, url, part, had, most).await {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        // Only a connection that broke or stopped is worth another try at once.
        let broke = error.get_ref().and_then(|error| error.downcast_ref::<reqwest::Error>()).is_some_and(|error| !error.is_status() && !error.is_builder());
        in_vain = if size(part) > had { 0 } else { in_vain + 1 };
        if !broke || in_vain >= IN_VAIN {
            return Err(error);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn size(part: &Path) -> u64 {
    fs::metadata(part).map_or(0, |found| found.len())
}

async fn once(client: &reqwest::Client, url: &str, part: &Path, had: u64, most: u64) -> io::Result<()> {
    let mut asked = client.get(url);
    if had > 0 {
        asked = asked.header(http::header::RANGE, format!("bytes={had}-"));
    }
    let answer = asked.send().await.map_err(io::Error::other)?;
    if had > 0 && answer.status() == http::StatusCode::RANGE_NOT_SATISFIABLE {
        // All of it is here, or more than there is: its check says which.
        return Ok(());
    }
    let goes_on = answer.status() == http::StatusCode::PARTIAL_CONTENT;
    let answer = answer.error_for_status().map_err(io::Error::other)?;
    if !goes_on {
        append_unflushed(part, 0, &[])?;
    }
    let mut total = if goes_on { had } else { 0 };
    let too_large = || Why::Damaged.error("The download is larger than expected.");
    if answer.content_length().is_some_and(|more| total.saturating_add(more) > most) {
        return Err(too_large());
    }
    let mut stream = answer.bytes_stream();
    while let Some(bytes) = stream.next().await {
        let bytes = bytes.map_err(io::Error::other)?;
        if total.saturating_add(bytes.len() as u64) > most {
            let _ = fs::remove_file(part);
            return Err(too_large());
        }
        // (Its check finds what a power cut left of it wanting.)
        append_unflushed(part, total, &bytes)?;
        total += bytes.len() as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

    /// Gives `whole`, at most `each` bytes an answer, then says nothing more (`hangs`) or hangs up.
    /// What each asked for, kept.
    async fn server(whole: Vec<u8>, each: usize, hangs: bool) -> (String, Arc<Plain<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let asked = Arc::new(Plain::new(Vec::new()));
        let kept = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (whole, kept) = (whole.clone(), kept.clone());
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        head.push(stream.read_u8().await.unwrap());
                    }
                    let head = String::from_utf8(head).unwrap().to_lowercase();
                    let range = head.lines().find_map(|line| line.strip_prefix("range: bytes=")).unwrap_or("").to_owned();
                    let from: usize = range.trim_end_matches('-').parse().unwrap_or(0);
                    kept.lock().unwrap().push(range);
                    let left = &whole[from.min(whole.len())..];
                    let status = if from > 0 { "206 Partial Content" } else { "200 OK" };
                    stream.write_all(format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n", left.len()).as_bytes()).await.unwrap();
                    stream.write_all(&left[..each.min(left.len())]).await.unwrap();
                    if hangs && left.len() > each {
                        std::future::pending::<()>().await;
                    }
                });
            }
        });
        (url, asked)
    }

    const QUIET: Duration = Duration::from_millis(300);

    #[tokio::test]
    async fn a_download_that_breaks_or_stops_goes_on_from_what_it_has() {
        let whole: Vec<u8> = (0..100_000_u32).flat_map(u32::to_le_bytes).collect();
        for hangs in [false, true] {
            let folder = tempfile::tempdir().unwrap();
            let part = folder.path().join("part");
            let (url, asked) = server(whole.clone(), 150_000, hangs).await;
            load_within(&url, &part, 1_000_000, QUIET).await.unwrap();
            assert!(fs::read(&part).unwrap() == whole);
            let asked = asked.lock().unwrap();
            assert_eq!(asked.len(), 3, "{asked:?}");
            assert_eq!(asked[1..], ["150000-", "300000-"]);
        }
    }

    #[tokio::test]
    async fn one_that_gives_nothing_ends_and_keeps_what_it_has_for_the_next_try() {
        let folder = tempfile::tempdir().unwrap();
        let part = folder.path().join("part");
        append_unflushed(&part, 0, &[7; 10]).unwrap();
        let (url, asked) = server(vec![7; 400], 0, true).await;
        let started = std::time::Instant::now();
        let error = load_within(&url, &part, 1000, QUIET).await.unwrap_err();
        assert_eq!(Why::of(&error), Some(Why::Stalled), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!((asked.lock().unwrap().len(), size(&part)), (2, 10));

        let (url, asked) = server(vec![7; 400], 400, false).await;
        load_within(&url, &part, 1000, QUIET).await.unwrap();
        assert_eq!((asked.lock().unwrap().as_slice(), size(&part)), (["10-".to_owned()].as_slice(), 400));
    }

    #[tokio::test]
    async fn no_connection_and_too_much_say_so() {
        let folder = tempfile::tempdir().unwrap();
        let part = folder.path().join("part");
        let error = load_within("http://127.0.0.1:1/file", &part, 1000, QUIET).await.unwrap_err();
        assert_eq!(Why::of(&error), Some(Why::NoConnection), "{error}");
        let (url, _) = server(vec![7; 4000], 4000, false).await;
        assert_eq!(Why::of(&load_within(&url, &part, 1000, QUIET).await.unwrap_err()), Some(Why::Damaged));
    }
}
