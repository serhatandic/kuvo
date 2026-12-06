//! Work Queue mail to each other computer goes out in the order it's posted, by a task of its own
//! (#5605). The main counts a change, or takes its whole queue as counted, and posts it without
//! waiting for the mail: a member gets the whole queue's pages and then each change counted after
//! it, in order, while the main's writes, and the mail coming in, never wait on the mailing.

use super::{PAGE_BYTES, files};
use crate::queue::store::Item;
use kuvo_peers::{
    directory::ComputerKey,
    relay::{RelayHandle, Sender},
};
use kuvo_wire::keys::Host;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

/// A line with nothing posted to it for this long ends its task (a new one starts if needed).
const IDLE: Duration = Duration::from_secs(300);

pub(super) enum Post {
    One(Value),
    /// The whole queue as counted at (`term`, `seq`), sent in pages; `sent` is set once the last
    /// page has gone (or couldn't).
    Whole { setup: String, term: u64, seq: u64, items: Arc<Vec<Item>>, sent: Arc<OnceLock<Instant>> },
}

/// Whether `value` goes in mail (not too big).
pub(super) fn fits(value: &Value) -> bool {
    kuvo_peers::work_queue_mails(value.clone(), jiff::Timestamp::now().as_millisecond()).is_some()
}

type Line = mpsc::UnboundedSender<(Host, Post)>;
/// Each computer's line, with the number it was opened as.
type Lines = Arc<Mutex<HashMap<ComputerKey, (u64, Line)>>>;

pub(super) struct Outbox {
    relay: Option<RelayHandle>,
    /// Each computer's line: what's posted to it, sent in turn.
    lines: Lines,
    opened: std::sync::atomic::AtomicU64,
}

fn locked(lines: &Lines) -> std::sync::MutexGuard<'_, HashMap<ComputerKey, (u64, Line)>> {
    lines.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Outbox {
    pub fn new(relay: Option<RelayHandle>) -> Self {
        Self { relay, lines: Lines::default(), opened: Default::default() }
    }

    /// Sent after whatever was posted to `to` before it. (Mail that's too big is not sent.)
    pub fn post(&self, to: Host, post: Post) {
        let Some(relay) = &self.relay else {
            return;
        };
        let mut lines = locked(&self.lines);
        let key = to.key;
        let fresh = || {
            let number = self.opened.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            (number, open(relay.sender.clone(), self.lines.clone(), key, number))
        };
        let line = lines.entry(key).or_insert_with(fresh);
        if let Err(mpsc::error::SendError(again)) = line.1.send((to, post)) {
            // (Its task panicked: a new line takes it.)
            *line = fresh();
            let _ = line.1.send(again);
        }
    }
}

/// A new line, and the task that sends what's posted to it.
fn open(sender: Sender, lines: Lines, key: ComputerKey, number: u64) -> Line {
    let (line, posted) = mpsc::unbounded_channel();
    tokio::spawn(deliver(sender, posted, lines, key, number));
    line
}

/// Sends each post in turn, until the outbox is gone or the line has been idle a while.
async fn deliver(sender: Sender, mut posted: mpsc::UnboundedReceiver<(Host, Post)>, lines: Lines, key: ComputerKey, number: u64) {
    loop {
        let next = match tokio::time::timeout(IDLE, posted.recv()).await {
            Ok(Some(next)) => next,
            Ok(None) => return,
            Err(_) => {
                // (Taken out of the outbox only with nothing waiting in it, under the lock posts take:
                // what's posted next goes in a new line, after everything this one sent.)
                let mut open = locked(&lines);
                match posted.try_recv() {
                    Ok(next) => next,
                    Err(_) => {
                        if open.get(&key).is_some_and(|(each, _)| *each == number) {
                            open.remove(&key);
                        }
                        return;
                    }
                }
            }
        };
        send(&sender, next.0, next.1).await;
    }
}

/// Marks a whole queue sent however its sending ends, a panic included.
struct Sent(Arc<OnceLock<Instant>>);

impl Drop for Sent {
    fn drop(&mut self) {
        let _ = self.0.set(Instant::now());
    }
}

async fn send(sender: &Sender, to: Host, post: Post) {
    match post {
        Post::One(value) => mail(sender, &to, value).await,
        Post::Whole { setup, term, seq, items, sent } => {
            let _sent = Sent(sent);
            send_whole(sender, &to, setup, term, seq, items).await;
        }
    }
}

/// The whole queue, a page at a time: only the page being sent is written out.
async fn send_whole(sender: &Sender, to: &Host, setup: String, term: u64, seq: u64, items: Arc<Vec<Item>>) {
    // (Writing out a large queue takes a while: not on the async workers.)
    let measured = items.clone();
    let ends = match tokio::task::spawn_blocking(move || files::item_page_ends(&measured, PAGE_BYTES)).await {
        Ok(ends) => ends,
        Err(error) => {
            eprintln!("Work Queue copy: the whole queue couldn't be written out for mail: {error}");
            return;
        }
    };
    let of = ends.len();
    let mut start = 0;
    for (page, end) in ends.into_iter().enumerate() {
        let (items, setup) = (items.clone(), setup.clone());
        let value = tokio::task::spawn_blocking(move || {
            let rows = files::item_rows(&items[start..end]);
            json!({"copy":{"setup":setup,"term":term,"seq":seq,"page":page,"of":of,"rows":rows}})
        })
        .await;
        match value {
            Ok(value) => mail(sender, to, value).await,
            Err(error) => {
                eprintln!("Work Queue copy: the whole queue couldn't be written out for mail: {error}");
                return;
            }
        }
        start = end;
    }
}

async fn mail(sender: &Sender, to: &Host, value: Value) {
    let now = jiff::Timestamp::now().as_millisecond();
    let Some(mails) = kuvo_peers::work_queue_mails(value, now) else {
        return;
    };
    for mail in mails {
        let _ = sender.mail(to.clone(), mail).await;
    }
}
