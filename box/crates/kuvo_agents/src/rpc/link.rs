//! The holder's socket under an RPC connection. The socket can go while the
//! holder and its agent keep running: then the same holder is taken up again,
//! at the line this side had got to, and the adapter never hears of it.
//!
//! `hold/1` never says which lines it took, so nothing uncertain is sent again.
//! A request or notification counts as taken only once its own answer, a later
//! one, or a note written after it shows it was. With one left that nothing
//! shows, the connection ends as lost, as it does when the holder, its agent or
//! whose it is isn't certain.
//!
//! An answer to the agent's own request names only its number, which the agent
//! may have withdrawn and given to another request meanwhile. So once a
//! connection was lost, an answer goes out only after the holder said on the new
//! one that the very request it's for, by its line, is open.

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
use tokio::{
    sync::{Notify, mpsc},
    time::Instant,
};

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
        let mut until = None;
        loop {
            let began = Instant::now();
            self.carry(&mut connection.0, &mut connection.1).await;
            // Closed first: a holder takes one controller of a generation at a time.
            drop(connection);
            let moved = {
                let mut sent = lock(&self.sent);
                if sent.over {
                    return;
                }
                std::mem::take(&mut sent.moved)
            };
            // A connection that ends at once with nothing new either way (a line too long for it,
            // say) is no reason to look for longer: the next one would end the same way.
            if moved || began.elapsed() >= WITHIN {
                until = None;
            }
            let until = *until.get_or_insert_with(|| Instant::now() + WITHIN);
            match self.resume(until).await {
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
                        let pass = {
                            let mut sent = lock(sent);
                            let pass = sent.heard(*sequence, line, *again);
                            if sent.doubtful {
                                sent.over = true;
                                return;
                            }
                            pass
                        };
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
                            Some(write) => lock(sent).queue(write),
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
    async fn resume(&mut self, until: Instant) -> Option<(ControllerInput, ControllerOutput)> {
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
                    Some(write) => lock(sent).queue(write),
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
            found = tokio::time::timeout_at(until, attempts) => found.ok().flatten(),
        }?;
        lock(sent).resumed(&controller.welcome.meta, controller.welcome.seq);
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
    /// The adapter's answer to what the agent asked on this line.
    Answer(u64),
    /// For this connection only. What's sent again is worked out anew for each.
    Again,
}

#[derive(Debug, PartialEq)]
enum Entry {
    Request(Value),
    /// A notification of the adapter's: no answer ever comes to it.
    Told,
    Note(Vec<(String, Digest)>),
}

/// An answer to the agent's own request, on its way or kept until that's known to be open.
struct Reply {
    /// When it went, if it did.
    at: Option<u64>,
    /// The line of the request it answers.
    asked: u64,
    line: String,
}

/// A request of the agent's that the adapter hasn't answered.
struct Ask {
    sequence: u64,
    /// The holder said on this connection that it's open.
    open: bool,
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
    /// What the agent asked last under each of its numbers, until that's answered.
    unanswered: HashMap<String, Ask>,
    /// The last line heard before this connection, and the holder's last as it was made.
    gap: Option<(u64, u64)>,
    /// Something new went or came over this connection.
    moved: bool,
    /// Which request the adapter's next answer is for can't be told.
    doubtful: bool,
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
            unanswered: HashMap::new(),
            gap: None,
            moved: false,
            doubtful: false,
            over: false,
        }
    }

    fn hands_over(&self) -> bool {
        self.waiting
            .iter()
            .any(|(_, write)| matches!(write, Write::Prepare(_)))
    }

    /// Takes in a write of the adapter's. An answer is tied to the request it's for, and after a
    /// lost connection kept until the holder says that one is still open.
    fn queue(&mut self, write: Write) {
        if let Write::Line(line) = &write
            && let Ok(Head {
                id: Some(id),
                method: None,
            }) = serde_json::from_str::<Head>(line)
        {
            match self.unanswered.remove(&id.to_string()) {
                Some(Ask {
                    sequence,
                    open: true,
                }) => self.waiting.push_back((Source::Answer(sequence), write)),
                Some(Ask { sequence, .. }) => self.replies.push(Reply {
                    at: None,
                    asked: sequence,
                    line: line.clone(),
                }),
                // It answers nothing known to be open: never sent over another connection.
                None if self.gap.is_some() => {}
                None => self.waiting.push_back((Source::Again, write)),
            }
            return;
        }
        self.waiting.push_back((Source::Adapter, write));
    }

    /// The write at the front went out whole.
    fn wrote(&mut self) {
        let Some((source, write)) = self.waiting.pop_front() else {
            return;
        };
        self.count += 1;
        let at = self.count;
        self.moved |= source != Source::Again;
        match write {
            Write::Line(line) => match serde_json::from_str::<Head>(&line) {
                Ok(Head {
                    id: Some(_),
                    method: None,
                }) => {
                    if let Source::Answer(asked) = source {
                        self.replies.push(Reply {
                            at: Some(at),
                            asked,
                            line,
                        });
                    }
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
        let already = again
            && ((sequence > self.start && sequence <= self.heard) || !self.asked.insert(sequence));
        self.heard = self.heard.max(sequence);
        if already {
            for ask in self.unanswered.values_mut() {
                ask.open |= ask.sequence == sequence;
            }
            if let Some(index) = self.replies.iter().position(|r| r.asked == sequence) {
                let reply = self.replies.swap_remove(index);
                let answer = (Source::Answer(sequence), Write::Line(reply.line));
                self.waiting.push_back(answer);
            }
            return false;
        }
        self.moved |= !again;
        let Ok(Head {
            id: Some(id),
            method,
        }) = serde_json::from_str::<Head>(line)
        else {
            return true;
        };
        if method.is_some() {
            let ask = Ask {
                sequence,
                open: true,
            };
            let before = self.unanswered.insert(id.to_string(), ask);
            if let (Some(before), Some((from, through))) = (before, self.gap)
                && before.sequence <= from
                && sequence <= through
            {
                // Its number was another request's when the connection was lost, and the answer
                // to that one may still be on its way here: nothing would tell them apart.
                self.doubtful = true;
                return false;
            }
        } else if let Some(at) = self.entries.iter().find_map(|(at, entry)| {
            matches!(entry, Entry::Request(own) if *own == id).then_some(*at)
        }) {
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
        self.replies
            .retain(|reply| reply.at.is_none_or(|sent| sent > at));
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
    /// What it may have missed and can safely hear twice goes first, then what still waits. An
    /// answer doesn't until its request is known to be open: the agent had until line `through`
    /// to withdraw that and give its number to another.
    fn resumed(&mut self, meta: &Metadata, through: u64) {
        self.gap = Some((self.heard, through));
        for ask in self.unanswered.values_mut() {
            ask.open = false;
        }
        self.entries.clear();
        self.base = digests(meta).into_iter().collect();
        for (source, write) in std::mem::take(&mut self.waiting) {
            match (source, write) {
                (Source::Adapter, write) => self.waiting.push_back((source, write)),
                (Source::Answer(asked), Write::Line(line)) => self.replies.push(Reply {
                    at: None,
                    asked,
                    line,
                }),
                _ => {}
            }
        }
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
