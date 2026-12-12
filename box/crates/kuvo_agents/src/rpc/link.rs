//! The holder's socket under an RPC connection. The socket can go while the
//! holder and its agent keep running: then the same holder is taken up again,
//! at the line this side had got to, and the adapter never hears of it.
//!
//! `hold/1` never says which lines it took, so nothing uncertain is sent again.
//! A request or notification counts as taken only once its own answer, a later
//! one, or a note written after it shows it was. With one left that nothing
//! shows, the connection ends as lost, as it does when the holder, its agent or
//! whose it is isn't certain.

use super::Write;
use crate::hold::{
    AgentProcess, Attachment, Controller, ControllerInput, ControllerOutput, Metadata, Output,
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    io,
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tokio::sync::{Notify, mpsc};

/// How long the same holder is looked for before the connection counts as lost.
const WITHIN: Duration = Duration::from_secs(5);
/// Writes kept track of. Past it nothing is certain until the agent's next answer.
const TRACKED: usize = 1000;

/// Carries `frames` and `writes` over `controller`'s socket until it ends for good.
pub(super) fn start(
    controller: Controller,
    agent: AgentProcess,
    frames: mpsc::Sender<Output>,
    writes: mpsc::Receiver<Write>,
) {
    let Controller {
        welcome,
        cursor,
        input,
        output,
        attachment,
        ..
    } = controller;
    let link = Link {
        frames,
        writes,
        attachment,
        agent,
        sent: Mutex::new(Sent::new(&welcome.meta, cursor)),
        more: Notify::new(),
    };
    tokio::spawn(link.run(input, output));
}

struct Link {
    frames: mpsc::Sender<Output>,
    writes: mpsc::Receiver<Write>,
    attachment: Attachment,
    agent: AgentProcess,
    sent: Mutex<Sent>,
    /// An answer waits to be sent again.
    more: Notify,
}

impl Link {
    async fn run(mut self, input: ControllerInput, output: ControllerOutput) {
        let mut connection = (input, output);
        loop {
            self.carry(&mut connection.0, &mut connection.1).await;
            // Closed first: a holder takes one controller of a generation at a time.
            drop(connection);
            if lock(&self.sent).over {
                return;
            }
            match self.resume().await {
                Some(next) => connection = next,
                None => return,
            }
        }
    }

    /// Both directions over one socket, until it ends.
    async fn carry(&mut self, input: &mut ControllerInput, output: &mut ControllerOutput) {
        let Self {
            frames,
            writes,
            sent,
            more,
            ..
        } = self;
        let (frames, sent, more) = (&*frames, &*sent, &*more);
        let read = async {
            while let Ok(frame) = output.next().await {
                // (Counted only once there's room for it: what isn't passed on comes again.)
                let Ok(room) = frames.reserve().await else {
                    lock(sent).over = true;
                    return;
                };
                let pass = match &frame {
                    Output::Line {
                        sequence,
                        line,
                        again,
                    } => {
                        let pass = lock(sent).heard(*sequence, line, *again);
                        if !pass {
                            more.notify_one();
                        }
                        pass
                    }
                    Output::Fenced { .. } | Output::Refused { .. } | Output::Exited { .. } => {
                        lock(sent).over = true;
                        true
                    }
                    Output::Stderr { .. } | Output::Prepared { .. } => true,
                };
                if pass {
                    room.send(frame);
                }
            }
        };
        let write = async {
            let mut broken = false;
            loop {
                let next = lock(sent).waiting.front().map(|(_, write)| write.clone());
                let Some(next) = next.filter(|_| !broken) else {
                    tokio::select! {
                        () = more.notified() => {}
                        write = writes.recv() => match write {
                            Some(write) => lock(sent).waiting.push_back((Source::Adapter, write)),
                            // Let go of: the agent is the next resident's.
                            None => {
                                lock(sent).over = true;
                                std::future::pending::<()>().await;
                            }
                        },
                    }
                    continue;
                };
                if matches!(next, Write::Prepare(_)) {
                    // From here on the next resident takes it up, never this one again.
                    lock(sent).over = true;
                }
                match send(input, next).await {
                    Ok(()) => lock(sent).wrote(),
                    // The holder got no whole line of it, so it still waits. What the holder
                    // said before it closed is read to its end.
                    Err(_) => broken = true,
                }
            }
        };
        tokio::select! {
            () = read => {}
            _ = write => {}
        }
    }

    /// The same holder again, or none: its agent ended, it's someone else's, or what it had taken
    /// isn't certain. Handing the agent over, or letting go of it, ends the search at once.
    async fn resume(&mut self) -> Option<(ControllerInput, ControllerOutput)> {
        let Self {
            writes,
            attachment,
            agent,
            sent,
            ..
        } = self;
        let (attachment, agent, sent) = (&*attachment, &*agent, &*sent);
        let let_go = async {
            while !lock(sent).hands_over() {
                match writes.recv().await {
                    Some(write) => lock(sent).waiting.push_back((Source::Adapter, write)),
                    None => return,
                }
            }
        };
        let attempts = async {
            let mut wait = Duration::from_millis(25);
            loop {
                let record = attachment.record(agent).await?;
                // (The holder may still be taking in what the last connection sent.)
                let cursor = lock(sent).certain(&record.meta);
                if let Some(cursor) = cursor
                    && let Ok(controller) = attachment.resume(cursor).await
                {
                    return Some(controller);
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_millis(500));
            }
        };
        let controller = tokio::select! {
            biased;
            () = let_go => None,
            found = tokio::time::timeout(WITHIN, attempts) => found.ok().flatten(),
        }?;
        lock(sent).resumed(&controller.welcome.meta);
        Some((controller.input, controller.output))
    }
}

async fn send(input: &mut ControllerInput, write: Write) -> io::Result<()> {
    match write {
        Write::Line(line) => input.write(line).await,
        Write::Ack(sequence) => input.acknowledge(sequence).await,
        Write::Note(meta) => input.note(meta).await,
        Write::Prepare(from) => input.prepare(from).await,
        Write::Unpin => input.unpin().await,
        Write::Signal(signal) => input.signal(&signal).await,
        Write::Bye => input.bye().await,
    }
}

fn lock(sent: &Mutex<Sent>) -> MutexGuard<'_, Sent> {
    sent.lock().unwrap_or_else(|poison| poison.into_inner())
}

type Digest = [u8; 32];

fn digest(value: &Value) -> Digest {
    Sha256::digest(value.to_string()).into()
}

fn digests(meta: &Metadata) -> Vec<(String, Digest)> {
    meta.iter()
        .map(|(key, value)| (key.clone(), digest(value)))
        .collect()
}

/// What tells a message's kind, without reading the rest of it.
#[derive(Deserialize)]
struct Head {
    id: Option<Value>,
    method: Option<IgnoredAny>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    Adapter,
    /// Sent again for the holder that was taken up: worked out anew each time.
    Again,
}

#[derive(Debug, PartialEq)]
enum Entry {
    Request(Value),
    /// A notification of the adapter's: no answer ever comes to it.
    Told,
    Note(Vec<(String, Digest)>),
}

/// An answer to the agent's own request.
struct Reply {
    at: u64,
    id: Value,
    line: String,
    /// The last line heard as it was written: it answers none that came later.
    heard: u64,
}

/// What went to the holder that nothing shows it took, and what came from it.
struct Sent {
    waiting: VecDeque<(Source, Write)>,
    /// How many writes went, to order `entries` and `replies`.
    count: u64,
    entries: VecDeque<(u64, Entry)>,
    replies: Vec<Reply>,
    /// Each noted key's value in the holder's record before `entries`.
    base: HashMap<String, Digest>,
    /// The latest of everything noted.
    noted: Metadata,
    acknowledged: Option<u64>,
    unpinned: bool,
    signal: Option<String>,
    /// Too much went to keep track of.
    untracked: bool,
    /// Where this side started, and the last line it heard.
    start: u64,
    heard: u64,
    /// The earlier open requests it was told again as it started.
    asked: BTreeSet<u64>,
    /// Ended, let go of or handed over: never taken up again.
    over: bool,
}

impl Sent {
    fn new(meta: &Metadata, cursor: u64) -> Self {
        Self {
            waiting: VecDeque::new(),
            count: 0,
            entries: VecDeque::new(),
            replies: Vec::new(),
            base: digests(meta).into_iter().collect(),
            noted: Metadata::new(),
            acknowledged: None,
            unpinned: false,
            signal: None,
            untracked: false,
            start: cursor,
            heard: cursor,
            asked: BTreeSet::new(),
            over: false,
        }
    }

    fn hands_over(&self) -> bool {
        self.waiting
            .iter()
            .any(|(_, write)| matches!(write, Write::Prepare(_)))
    }

    /// The write at the front went out whole.
    fn wrote(&mut self) {
        let Some((source, write)) = self.waiting.pop_front() else {
            return;
        };
        self.count += 1;
        let at = self.count;
        match write {
            Write::Line(line) => match serde_json::from_str::<Head>(&line) {
                Ok(Head {
                    id: Some(id),
                    method: None,
                }) => {
                    let before = self.replies.iter().position(|reply| reply.id == id);
                    let before = before.map(|index| self.replies.swap_remove(index));
                    // (Sent again, it still answers only what it did at first.)
                    let heard = before
                        .filter(|_| source == Source::Again)
                        .map_or(self.heard, |reply| reply.heard);
                    self.replies.push(Reply {
                        at,
                        id,
                        line,
                        heard,
                    });
                }
                Ok(Head {
                    id: Some(id),
                    method: Some(_),
                }) => self.entries.push_back((at, Entry::Request(id))),
                _ => self.entries.push_back((at, Entry::Told)),
            },
            Write::Note(meta) => {
                self.entries.push_back((at, Entry::Note(digests(&meta))));
                self.noted.extend(meta);
            }
            Write::Ack(sequence) => self.acknowledged = Some(sequence),
            Write::Unpin => self.unpinned = true,
            Write::Signal(signal) => self.signal = Some(signal),
            Write::Prepare(_) | Write::Bye => {}
        }
        if self.entries.len() + self.replies.len() > TRACKED {
            self.taken(at);
            self.untracked = true;
        }
    }

    /// Takes in a line of the holder's. Whether the adapter is to hear it: an open request that
    /// comes again after a lost connection was already asked, and only its answer may be missing.
    fn heard(&mut self, sequence: u64, line: &str, again: bool) -> bool {
        if again {
            let already =
                (sequence > self.start && sequence <= self.heard) || !self.asked.insert(sequence);
            if already
                && let Ok(Head { id: Some(id), .. }) = serde_json::from_str::<Head>(line)
                && let Some(reply) = self
                    .replies
                    .iter()
                    .find(|reply| reply.id == id && reply.heard >= sequence)
            {
                let answer = Write::Line(reply.line.clone());
                self.waiting.push_back((Source::Again, answer));
            }
            self.heard = self.heard.max(sequence);
            return !already;
        }
        self.heard = self.heard.max(sequence);
        if self
            .entries
            .iter()
            .any(|(_, entry)| matches!(entry, Entry::Request(_)))
            && let Ok(Head {
                id: Some(id),
                method: None,
            }) = serde_json::from_str::<Head>(line)
            && let Some(at) = self.entries.iter().find_map(|(at, entry)| {
                matches!(entry, Entry::Request(own) if *own == id).then_some(*at)
            })
        {
            // The holder takes lines in order: everything before this one too.
            self.taken(at);
            self.untracked = false;
        }
        true
    }

    /// The holder took every write up to `at`.
    fn taken(&mut self, at: u64) {
        while self.entries.front().is_some_and(|(entry, _)| *entry <= at) {
            if let Some((_, Entry::Note(note))) = self.entries.pop_front() {
                self.base.extend(note);
            }
        }
        self.replies.retain(|reply| reply.at > at);
    }

    /// Where to go on from, once what the holder noted shows it took every request and
    /// notification. Only a value that was never there before shows a note was taken.
    fn certain(&mut self, meta: &Metadata) -> Option<u64> {
        if self.untracked {
            return None;
        }
        let through = digests(meta)
            .into_iter()
            .filter(|(key, value)| self.base.get(key) != Some(value))
            .filter_map(|noted| {
                self.entries.iter().find_map(|(at, entry)| {
                    matches!(entry, Entry::Note(note) if note.contains(&noted)).then_some(*at)
                })
            })
            .max();
        if let Some(at) = through {
            self.taken(at);
        }
        self.entries
            .iter()
            .all(|(_, entry)| matches!(entry, Entry::Note(_)))
            .then_some(self.heard)
    }

    /// The holder is taken up again: nothing the last connection sent can reach it any more.
    /// What it may have missed and can safely hear twice goes first, then what still waits.
    fn resumed(&mut self, meta: &Metadata) {
        self.entries.clear();
        self.base = digests(meta).into_iter().collect();
        self.waiting
            .retain(|(source, _)| *source == Source::Adapter);
        let missing: Metadata = self
            .noted
            .iter()
            .filter(|(key, value)| meta.get(key.as_str()) != Some(*value))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let first = [
            self.signal.clone().map(Write::Signal),
            (!missing.is_empty()).then_some(Write::Note(missing)),
            self.unpinned.then_some(Write::Unpin),
            self.acknowledged.map(Write::Ack),
        ];
        for write in first.into_iter().flatten().rev() {
            self.waiting.push_front((Source::Again, write));
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
