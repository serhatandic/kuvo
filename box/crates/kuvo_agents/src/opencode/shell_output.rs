//! What a command OpenCode runs prints while it runs. Its shell tool says only the shell's ID
//! (`shellID`) while the command runs; its server keeps what the command prints and hands it
//! over by position (`GET /api/shell/{id}/output?cursor=`). Each running command is followed,
//! one request at a time, and what's new is told as the step's running output. An OpenCode
//! without that route shows nothing until the command ends, as before.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use reqwest::Method;
use serde_json::Value;
use tokio::{sync::mpsc, task::JoinSet};

use super::server::{self, Caller};

/// How often a running command's output is asked for.
const POLL: Duration = Duration::from_millis(300);
/// The longest wait between tries after its server didn't answer.
const BACK_OFF: Duration = Duration::from_secs(5);
/// Bytes asked for at once: more than is kept, so one page reads the end.
const PAGE: u64 = 128 * 1024;
/// Further behind than this, only the end is read: the step keeps its last 30,000 characters,
/// which this many bytes always holds (a character is at most four).
const TAIL_BYTES: u64 = 120_000;

/// Said once for every box, not for each command.
static NO_ROUTE_SAID: AtomicBool = AtomicBool::new(false);

/// New output of one running command.
pub(super) struct Printed {
    /// The OpenCode session whose step it is.
    pub session: String,
    pub call: String,
    pub text: String,
    /// What's shown so far is replaced, not added to (its middle was skipped).
    pub restart: bool,
}

/// The turn's running commands, each followed by one task.
pub(super) struct Followers {
    caller: Caller,
    directory: PathBuf,
    sender: mpsc::Sender<Printed>,
    receiver: Option<mpsc::Receiver<Printed>>,
    /// By shell ID: its session and step. A follower that stopped stays until its step ends,
    /// so it isn't started again.
    following: HashMap<String, (String, String, tokio::task::AbortHandle)>,
    tasks: JoinSet<()>,
    /// Its OpenCode has no such route: no more are started.
    unsupported: std::sync::Arc<AtomicBool>,
}

impl Followers {
    pub fn new(caller: Caller, directory: PathBuf) -> Self {
        // (A few pages at most: a follower waits for the turn to take them, never piles up.)
        let (sender, receiver) = mpsc::channel(4);
        Self {
            caller,
            directory,
            sender,
            receiver: Some(receiver),
            following: HashMap::new(),
            tasks: JoinSet::new(),
            unsupported: Default::default(),
        }
    }

    /// Where their output comes, taken once by the turn's listener.
    pub fn take_receiver(&mut self) -> Option<mpsc::Receiver<Printed>> {
        self.receiver.take()
    }

    /// The commands `session` runs now, as `(step, shell)`: each new one followed, and the
    /// followers of ones that ended stopped.
    pub fn sync(&mut self, session: &str, running: &[(String, String)]) {
        while self.tasks.try_join_next().is_some() {}
        self.following.retain(|shell, (owner, call, handle)| {
            let keep = owner != session
                || running.iter().any(|(open, id)| open == call && id == shell);
            if !keep {
                handle.abort();
            }
            keep
        });
        if self.unsupported.load(Ordering::Relaxed) {
            return;
        }
        for (call, shell) in running {
            if self.following.contains_key(shell) {
                continue;
            }
            let follower = Follower {
                caller: self.caller.clone(),
                directory: self.directory.clone(),
                shell: shell.clone(),
                session: session.to_owned(),
                call: call.clone(),
                sender: self.sender.clone(),
                unsupported: self.unsupported.clone(),
            };
            let handle = self.tasks.spawn(follower.run());
            self.following
                .insert(shell.clone(), (session.to_owned(), call.clone(), handle));
        }
    }

    /// The turn is over (or leaves this resident): none goes on.
    pub fn stop_all(&mut self) {
        self.following.clear();
        self.tasks.abort_all();
    }
}

struct Follower {
    caller: Caller,
    directory: PathBuf,
    shell: String,
    session: String,
    call: String,
    sender: mpsc::Sender<Printed>,
    unsupported: std::sync::Arc<AtomicBool>,
}

/// One page of its output.
#[derive(Debug, PartialEq)]
struct Page {
    output: String,
    cursor: u64,
    size: u64,
}

impl Follower {
    async fn run(self) {
        let mut cursor = 0;
        let mut restart = false;
        let mut wait = POLL;
        loop {
            let path = format!(
                "api/shell/{}/output?cursor={cursor}&limit={PAGE}",
                server::encode(&self.shell)
            );
            let answer = self
                .caller
                .call(Method::GET, &path, None, Some(&self.directory))
                .await;
            let page = match answer {
                Ok(answer) => match page(&answer) {
                    Some(page) => page,
                    // (An older OpenCode answering an unknown route with its web page.)
                    None => return self.no_route(),
                },
                Err(failure) if failure.no_such_route() => return self.no_route(),
                // (Its own "not found" names the shell: gone already, its step about to end.)
                Err(failure) if failure.status == Some(404) => return,
                Err(_) => {
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(BACK_OFF);
                    continue;
                }
            };
            wait = POLL;
            // Far behind: only the end is kept, so only the end is read, at once. (Once: a
            // page read from there is taken, however much came meanwhile, so a command printing
            // on and on is asked at most twice a poll.)
            if !restart && page.size.saturating_sub(cursor) > TAIL_BYTES {
                cursor = page.size - TAIL_BYTES;
                restart = true;
                continue;
            }
            let (text, next) = whole(&page, cursor, restart);
            let moved = next > cursor;
            cursor = next;
            if !text.is_empty() || restart && moved {
                let printed = Printed {
                    session: self.session.clone(),
                    call: self.call.clone(),
                    text,
                    restart: std::mem::take(&mut restart),
                };
                if self.sender.send(printed).await.is_err() {
                    return;
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }

    fn no_route(&self) {
        self.unsupported.store(true, Ordering::Relaxed);
        if !NO_ROUTE_SAID.swap(true, Ordering::Relaxed) {
            eprintln!(
                "This OpenCode can't show a command's output while it runs (no shell output route): shown when it ends."
            );
        }
    }
}

fn page(answer: &Value) -> Option<Page> {
    let data = &answer["data"];
    Some(Page {
        output: data["output"].as_str()?.to_owned(),
        cursor: data["cursor"].as_u64()?,
        size: data["size"].as_u64()?,
    })
}

/// A page's text in whole characters, and where the next one starts. The server cuts pages by
/// bytes, so one can end partway through a character, which it gives as U+FFFD: that character
/// is read again with the next page. One that starts partway through (`skipped`: its start was
/// cut off) loses its broken first character. Only what's shown while it runs: a command whose
/// last bytes really are U+FFFD or a stray byte shows them once more follows, or with its result.
/// Where a page holds U+FFFD elsewhere, a character cut at its end shows as U+FFFD.
fn whole(page: &Page, from: u64, skipped: bool) -> (String, u64) {
    let mut text = page.output.as_str();
    if skipped {
        text = text.trim_start_matches('\u{FFFD}');
    }
    let read = page.cursor.saturating_sub(from);
    if let Some(kept) = text.strip_suffix('\u{FFFD}')
        && !kept.contains('\u{FFFD}')
    {
        // (Only when the rest is clean does its byte length say how much of it is partial.)
        let start_cut = (page.output.len() - text.len()) as u64 / 3;
        let partial = read.saturating_sub(start_cut + kept.len() as u64);
        if (1..=3).contains(&partial) {
            return (kept.to_owned(), page.cursor - partial);
        }
    }
    (text.to_owned(), page.cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(bytes: &[u8], from: u64) -> Page {
        Page {
            output: String::from_utf8_lossy(bytes).into_owned(),
            cursor: from + bytes.len() as u64,
            size: from + bytes.len() as u64,
        }
    }

    #[test]
    fn a_character_cut_at_the_end_of_a_page_is_read_with_the_next() {
        let bytes = "ok é".as_bytes();
        // (The page ends one byte into "é".)
        let first = decoded(&bytes[..4], 0);
        assert_eq!(whole(&first, 0, false), ("ok ".into(), 3));
        let second = decoded(&bytes[3..], 3);
        assert_eq!(whole(&second, 3, false), ("é".into(), 5));
        // Whole pages are taken as they are.
        assert_eq!(whole(&decoded(b"done\n", 5), 5, false), ("done\n".into(), 10));
    }

    // A command that prints faster than it's read (its stand-in server's output grows by more
    // than is kept between any two requests): its end is shown, and it's asked at most twice a
    // poll, never in a loop.
    #[tokio::test]
    async fn a_command_printing_on_and_on_is_shown_from_its_end_and_asked_at_most_twice_a_poll() {
        use http_body_util::Full;
        use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
        use std::{
            collections::HashMap,
            convert::Infallible,
            sync::{Arc, atomic::AtomicU64},
        };

        let scratch = tempfile::tempdir().unwrap();
        let asked = Arc::new(AtomicU64::new(0));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let counted = asked.clone();
        let http = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let asked = counted.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let asked = asked.clone();
                        async move {
                            let query: HashMap<String, u64> = request.uri().query().unwrap_or("").split('&')
                                .filter_map(|pair| pair.split_once('='))
                                .filter_map(|(key, value)| Some((key.to_owned(), value.parse().ok()?)))
                                .collect();
                            let size = (asked.fetch_add(1, Ordering::SeqCst) + 1) * 300_000;
                            let from = query["cursor"].min(size);
                            let to = (from + query["limit"]).min(size);
                            let page = "x".repeat((to - from) as usize);
                            let body = serde_json::json!({"location": {}, "data": {"output": page, "cursor": to, "size": size, "truncated": false}});
                            Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(body.to_string()))))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                        .await;
                });
            }
        });
        let server = super::super::server::Server::new(
            scratch.path(),
            super::super::OpenCodeProgram { executable: scratch.path().join("unused-opencode"), env: Default::default() },
        );
        let caller = super::super::server::Use::test_http(server, port).caller();
        let mut followers = Followers::new(caller, scratch.path().to_owned());
        let mut printed = followers.take_receiver().unwrap();
        followers.sync("ses_run", &[("call_1".into(), "sh_flood".into())]);
        let mut pages = Vec::new();
        let _ = tokio::time::timeout(Duration::from_millis(1000), async {
            while let Some(page) = printed.recv().await {
                pages.push(page);
            }
        })
        .await;
        followers.stop_all();
        http.abort();
        // (A second and a bit: four polls at most, two requests each.)
        assert!(asked.load(Ordering::SeqCst) <= 8, "asked {} times", asked.load(Ordering::SeqCst));
        assert!(!pages.is_empty());
        assert!(pages.iter().all(|page| page.restart && page.call == "call_1"
            && !page.text.is_empty() && page.text.len() as u64 <= PAGE));
    }

    #[test]
    fn a_page_read_from_partway_through_a_character_drops_its_broken_start() {
        let bytes = "é1".as_bytes();
        let page = decoded(&bytes[1..], 1);
        assert_eq!(whole(&page, 1, true), ("1".into(), 3));
    }
}
