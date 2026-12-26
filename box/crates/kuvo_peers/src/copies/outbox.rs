//! A list's mail to each other computer goes out in the order it's posted, by a task of its own
//! (#5605). The main counts a change, or takes its whole list as counted, and posts it without
//! waiting for the mail: a member gets the whole list's pages and then each change counted after
//! it, in order, while the main's writes, and the mail coming in, never wait on the mailing.

use crate::{
    directory::ComputerKey,
    parts::{LONG_FEATURE, list_mails},
    relay::{RelayHandle, Sender},
    setup_lists::Reader,
};
use kuvo_wire::{keys::Host, mail::Envelope};
use serde_json::Value;
use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

/// A line with nothing posted to it for this long ends its task (a new one starts if needed).
const IDLE: Duration = Duration::from_secs(300);

pub enum Post {
    One(Value),
    /// A reply already split to fit, in order with the changes it acknowledges.
    Reply(Vec<Envelope>),
    /// A whole list, sent in pages; set once the last page has gone (or couldn't): `Offer::new`.
    Whole(Arc<dyn Whole>, Arc<OnceLock<Instant>>),
}

/// A whole list as it was counted, to be written out a page at a time.
pub trait Whole: Send + Sync {
    /// Where each page ends (`page_ends`).
    fn ends(&self) -> Vec<usize>;
    /// The mail with these rows, page `page` of `of`.
    fn page(&self, rows: Range<usize>, page: usize, of: usize) -> Value;
}

/// How a value goes in mail; none if it's too big.
/// Where a line's mail goes, and how.
#[derive(Clone)]
struct Way {
    sender: Sender,
    peers: Reader,
    /// The list, as the log names it.
    list: &'static str,
}

type Line = mpsc::UnboundedSender<(Host, Post)>;
/// Each computer's line, with the number it was opened as.
type Lines = Arc<Mutex<HashMap<ComputerKey, (u64, Line)>>>;

pub struct Outbox {
    relay: Option<RelayHandle>,
    peers: Reader,
    list: &'static str,
    /// Each computer's line: what's posted to it, sent in turn.
    lines: Lines,
    opened: std::sync::atomic::AtomicU64,
}

fn locked(lines: &Lines) -> std::sync::MutexGuard<'_, HashMap<ComputerKey, (u64, Line)>> {
    lines.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `value` as mail to `to`. None: it's more than that computer takes.
fn mails(peers: &Reader, to: &ComputerKey, value: Value) -> Option<Vec<Envelope>> {
    list_mails(value, kuvo_store::now_ms(), peers.view().advertises(to, LONG_FEATURE))
}

impl Outbox {
    pub fn new(relay: Option<RelayHandle>, list: &'static str, peers: Reader) -> Self {
        Self { relay, peers, list, lines: Lines::default(), opened: Default::default() }
    }

    /// Whether `value` goes in mail to `to` (not too big).
    pub fn fits(&self, to: &ComputerKey, value: &Value) -> bool {
        mails(&self.peers, to, value.clone()).is_some()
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
            let way = Way { sender: relay.sender.clone(), peers: self.peers.clone(), list: self.list };
            (number, open(way, self.lines.clone(), key, number))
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
fn open(way: Way, lines: Lines, key: ComputerKey, number: u64) -> Line {
    let (line, posted) = mpsc::unbounded_channel();
    tokio::spawn(deliver(way, posted, lines, key, number));
    line
}

/// Sends each post in turn, until the outbox is gone or the line has been idle a while.
async fn deliver(way: Way, mut posted: mpsc::UnboundedReceiver<(Host, Post)>, lines: Lines, key: ComputerKey, number: u64) {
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
        send(&way, next.0, next.1).await;
    }
}

/// Marks a whole list sent however its sending ends, a panic included.
struct Sent(Arc<OnceLock<Instant>>);

impl Drop for Sent {
    fn drop(&mut self) {
        let _ = self.0.set(Instant::now());
    }
}

async fn send(way: &Way, to: Host, post: Post) {
    match post {
        Post::One(value) => mail(way, &to, value).await,
        Post::Reply(mails) => send_mails(way, &to, mails).await,
        Post::Whole(whole, sent) => {
            let _sent = Sent(sent);
            send_whole(way, &to, whole).await;
        }
    }
}

/// The whole list, a page at a time: only the page being sent is written out.
async fn send_whole(way: &Way, to: &Host, whole: Arc<dyn Whole>) {
    let failed = |error| eprintln!("{}: the whole list couldn't be written out for mail: {error}", way.list);
    // (Writing out a large list takes a while: not on the async workers.)
    let measured = whole.clone();
    let ends = match tokio::task::spawn_blocking(move || measured.ends()).await {
        Ok(ends) => ends,
        Err(error) => return failed(error),
    };
    let of = ends.len();
    let mut start = 0;
    for (page, end) in ends.into_iter().enumerate() {
        let written = whole.clone();
        match tokio::task::spawn_blocking(move || written.page(start..end, page, of)).await {
            Ok(value) => mail(way, to, value).await,
            Err(error) => return failed(error),
        }
        start = end;
    }
}

async fn mail(way: &Way, to: &Host, value: Value) {
    let Some(mails) = mails(&way.peers, &to.key, value) else {
        return;
    };
    send_mails(way, to, mails).await;
}

async fn send_mails(way: &Way, to: &Host, mails: Vec<Envelope>) {
    for mail in mails {
        let _ = way.sender.mail(to.clone(), mail).await;
    }
}
