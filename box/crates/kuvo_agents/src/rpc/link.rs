//! The holder's socket under an RPC connection. The socket can go while the
//! holder and its agent keep running: then the same holder is taken up again,
//! at the line this side had got to, and the adapter never hears of it.
//!
//! `hold/1` never says which lines it took, so nothing uncertain is sent again.
//! A request or notification counts as taken only once its own answer, a later
//! one, or a fresh note in its frame or a later one shows it was. With one left that nothing
//! shows, the connection ends as lost, as it does when the holder, its agent or
//! whose it is isn't certain.
//!
//! An answer to the agent's own request names only its number, which the agent
//! may have withdrawn and given to another request meanwhile. So once a
//! connection was lost, an answer goes out only after the holder said on the new
//! one that the very request it's for, by its line, is open. The adapter says
//! which request it answers by the line it came on ([`super::Rpc::answer`]): an
//! answer whose request another took the number of since never goes. Every answer
//! also names that line's digest, so a holder that has another request open under
//! the number refuses it.
//!
//! Claude Code's connection is carried the same way ([`Dialect::Claude`]). Its
//! holder never tells a request again, so on the new connection the conversation
//! asks Claude Code itself what it's still asking (`initialize`, told by the
//! count [`start`] returns): those requests are open, and an answer kept for any
//! other never goes.

use super::Write;
use crate::hold::{
    AgentProcess, Attachment, Controller, ControllerInput, ControllerOutput, Metadata, Output,
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    io,
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc, watch},
    time::Instant,
};

/// How long the same holder is looked for before the connection counts as lost.
const WITHIN: Duration = Duration::from_secs(5);
/// Writes kept track of. Past it nothing is certain until the agent's next answer.
const TRACKED: usize = 1000;
/// How long the socket stays after the last write when that included a signal.
const LINGER: Duration = Duration::from_secs(1);

/// On a holder that needs two frames, a recovery record precedes a
/// request, but a receipt can only follow the input it confirms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NoteOrder {
    Before,
    After,
}

/// Which agent protocol the lines are in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Dialect {
    /// A request has an `id` and a `method`; its answer the `id` alone.
    JsonRpc,
    /// Claude Code's `control_request` lines, by `request_id`, and their `control_response`s.
    Claude,
}

/// Carries `frames` and `writes` over `controller`'s socket until it ends for good. The count it
/// returns goes up each time the same holder is taken up again.
pub(crate) fn start(
    controller: Controller,
    agent: AgentProcess,
    frames: mpsc::Sender<Output>,
    writes: mpsc::Receiver<Write>,
    dialect: Dialect,
) -> watch::Receiver<u64> {
    let Controller {
        welcome,
        cursor,
        input,
        output,
        attachment,
        ..
    } = controller;
    let (resumed, resumptions) = watch::channel(0);
    let link = Link {
        frames,
        writes,
        attachment,
        agent,
        sent: Mutex::new(Sent::new(&welcome.meta, cursor, dialect)),
        more: Notify::new(),
        resumed,
    };
    tokio::spawn(link.run(input, output));
    resumptions
}

struct Link {
    frames: mpsc::Sender<Output>,
    writes: mpsc::Receiver<Write>,
    attachment: Attachment,
    agent: AgentProcess,
    sent: Mutex<Sent>,
    /// An answer waits to be sent again.
    more: Notify,
    resumed: watch::Sender<u64>,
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
                Some(next) => {
                    connection = next;
                    self.resumed.send_modify(|count| *count += 1);
                }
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
                    // Nothing reads the agent any more. What's still written (a stop, say) goes
                    // before the socket does, once writing ends too: its output is read on,
                    // unheard, meanwhile.
                    lock(sent).over = true;
                    while output.next().await.is_ok() {}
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
                        // (An answer it held back, or one the agent's list shows lost, may go now.)
                        if !lock(sent).waiting.is_empty() {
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
                let next = lock(sent).waiting.front().cloned();
                let Some((source, next)) = next.filter(|_| !broken) else {
                    tokio::select! {
                        () = more.notified() => {}
                        write = writes.recv() => match write {
                            Some(write) => lock(sent).queue(write),
                            // Let go of: the agent is the next resident's. (Everything written
                            // went first.) Once nothing reads what it says either, the socket goes.
                            None => {
                                let signalled = {
                                    let mut sent = lock(sent);
                                    sent.over = true;
                                    sent.signal.is_some()
                                };
                                frames.closed().await;
                                // A holder writing to a socket that's gone lets go of it, maybe
                                // before reading a signal still in it: the socket stays a moment,
                                // unless the holder closes it first.
                                if signalled {
                                    tokio::time::sleep(LINGER).await;
                                }
                                return;
                            }
                        },
                    }
                    continue;
                };
                if matches!(next, Write::Prepare(_)) {
                    // From here on the next resident takes it up, never this one again.
                    lock(sent).over = true;
                }
                // COMPAT(2027-03-11): Through beta 106 a holder ignores meta on
                // a line. Choose here, even for writes received during resume.
                // Keep the pair intact until this socket accepts its first frame.
                let (next, split) = match next {
                    Write::Noted(line, meta, order) if !input.noted_input => {
                        let line = Write::Line(line);
                        let note = Write::Note(meta);
                        let (first, last) = match order {
                            NoteOrder::Before => (note, line),
                            NoteOrder::After => (line, note),
                        };
                        (first.clone(), Some((first, last)))
                    }
                    other => (other, None),
                };
                match send(input, &source, next).await {
                    Ok(()) => {
                        let mut sent = lock(sent);
                        if let Some((first, last)) = split {
                            sent.waiting[0].1 = last;
                            sent.waiting.push_front((source, first));
                        }
                        sent.wrote();
                    }
                    // The holder got no whole line of it, so it still waits. What the holder
                    // said before it closed is read to its end.
                    Err(_) => broken = true,
                }
            }
        };
        tokio::select! {
            () = read => {}
            () = write => {}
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

/// What's written to a holder through a link, in order. Writing fails only once the link ended.
pub(crate) struct Writer(mpsc::Sender<Write>);

impl Writer {
    pub fn new(writes: mpsc::Sender<Write>) -> Self {
        Self(writes)
    }

    async fn send(&self, write: Write) -> io::Result<()> {
        self.0
            .send(write)
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }

    pub async fn write(&mut self, line: impl Into<String>) -> io::Result<()> {
        self.send(Write::Line(line.into())).await
    }

    pub async fn write_noted(&mut self, line: String, meta: Metadata, order: NoteOrder) -> io::Result<()> {
        self.send(Write::Noted(line, meta, order)).await
    }

    pub async fn acknowledge(&mut self, sequence: u64) -> io::Result<()> {
        self.send(Write::Ack(sequence)).await
    }

    pub async fn note(&mut self, meta: Metadata) -> io::Result<()> {
        self.send(Write::Note(meta)).await
    }

    pub async fn prepare(&mut self, from: u64) -> io::Result<()> {
        self.send(Write::Prepare(from)).await
    }

    pub async fn unpin(&mut self) -> io::Result<()> {
        self.send(Write::Unpin).await
    }

    pub async fn end(&mut self) -> io::Result<()> {
        self.send(Write::End).await
    }

    pub async fn signal(&mut self, signal: &str) -> io::Result<()> {
        self.send(Write::Signal(signal.into())).await
    }

    pub async fn bye(&mut self) -> io::Result<()> {
        self.send(Write::Bye).await
    }
}

async fn send(input: &mut ControllerInput, source: &Source, write: Write) -> io::Result<()> {
    match write {
        Write::Noted(line, meta, _) => input.write_noted(line, meta).await,
        Write::Line(line) | Write::Answer(line, _) => match source {
            Source::Answer {
                digest: Some(digest),
                ..
            } => input.answer(line, digest.clone()).await,
            _ => input.write(line).await,
        },
        Write::End => input.end().await,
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

/// What tells a JSON-RPC message's kind, without reading the rest of it.
#[derive(Deserialize)]
struct Head {
    id: Option<Value>,
    method: Option<IgnoredAny>,
}

/// The same for Claude Code's control lines.
#[derive(Deserialize)]
struct ControlHead {
    #[serde(rename = "type")]
    kind: String,
    request_id: Option<Value>,
    request: Option<ControlRequest>,
    response: Option<ControlReply>,
}

#[derive(Deserialize)]
struct ControlRequest {
    subtype: Option<String>,
}

#[derive(Deserialize)]
struct ControlReply {
    request_id: Option<Value>,
    pending_permission_requests: Option<Vec<Listed>>,
}

#[derive(Deserialize)]
struct Listed {
    request_id: Option<Value>,
}

/// What a line is.
#[derive(Debug, PartialEq)]
enum Kind {
    /// A request, by its number.
    Request(Value),
    Initialize(Value),
    /// The answer to the request with this number, and what the agent says it's still asking, if
    /// it says.
    Answer(Value, Option<Vec<Value>>),
    Other,
}

impl Dialect {
    fn kind(self, line: &str) -> Kind {
        match self {
            Self::JsonRpc => match serde_json::from_str::<Head>(line) {
                Ok(Head {
                    id: Some(id),
                    method: Some(_),
                }) => Kind::Request(id),
                Ok(Head {
                    id: Some(id),
                    method: None,
                }) => Kind::Answer(id, None),
                _ => Kind::Other,
            },
            Self::Claude => {
                // (Nearly every line is a message of the conversation: only a control line is read.)
                if !line.contains("\"control_") {
                    return Kind::Other;
                }
                let Ok(head) = serde_json::from_str::<ControlHead>(line) else {
                    return Kind::Other;
                };
                match (head.kind.as_str(), head.request_id, head.response) {
                    ("control_request", Some(id), _)
                        if head.request.and_then(|request| request.subtype).as_deref()
                            == Some("initialize") =>
                    {
                        Kind::Initialize(id)
                    }
                    ("control_request", Some(id), _) => Kind::Request(id),
                    (
                        "control_response",
                        _,
                        Some(ControlReply {
                            request_id: Some(id),
                            pending_permission_requests,
                        }),
                    ) => Kind::Answer(
                        id,
                        pending_permission_requests.map(|asks| {
                            asks.into_iter().filter_map(|ask| ask.request_id).collect()
                        }),
                    ),
                    _ => Kind::Other,
                }
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Source {
    Adapter,
    /// The adapter's answer to what the agent asked on line `asked`, whose `line_digest` that is,
    /// when it was heard.
    Answer {
        asked: u64,
        digest: Option<String>,
    },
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
    /// That request's number, and its line's digest if it was heard.
    id: String,
    digest: Option<String>,
    line: String,
}

impl Reply {
    fn again(self) -> (Source, Write) {
        let source = Source::Answer {
            asked: self.asked,
            digest: self.digest,
        };
        (source, Write::Line(self.line))
    }
}

/// A request of the agent's that the adapter hasn't answered.
struct Ask {
    sequence: u64,
    /// The holder said on this connection that it's open.
    open: bool,
    /// Its line's `line_digest`, if it was heard (one only listed wasn't).
    digest: Option<String>,
}

/// What went to the holder that nothing shows it took, and what came from it.
struct Sent {
    dialect: Dialect,
    waiting: VecDeque<(Source, Write)>,
    /// How many writes went, to order `entries` and `replies`.
    count: u64,
    entries: VecDeque<(u64, Entry)>,
    /// Only the current connection's last initialize can establish which asks
    /// are open. Its position survives a later write being acknowledged first.
    listing: Option<(Value, u64)>,
    replies: Vec<Reply>,
    /// Each noted key's value in the holder's record before `entries`.
    base: HashMap<String, Digest>,
    /// The latest of everything noted.
    noted: Metadata,
    acknowledged: Option<u64>,
    unpinned: bool,
    signal: Option<String>,
    /// The agent's input was closed.
    ended: bool,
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
    fn new(meta: &Metadata, cursor: u64, dialect: Dialect) -> Self {
        Self {
            dialect,
            waiting: VecDeque::new(),
            count: 0,
            entries: VecDeque::new(),
            listing: None,
            replies: Vec::new(),
            base: digests(meta).into_iter().collect(),
            noted: Metadata::new(),
            acknowledged: None,
            unpinned: false,
            signal: None,
            ended: false,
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
        let (write, asked) = match write {
            Write::Answer(line, asked) => (Write::Line(line), Some(asked)),
            write => (write, None),
        };
        if let Write::Line(line) = &write
            && let Kind::Answer(id, _) = self.dialect.kind(line)
        {
            let id = id.to_string();
            // Its request is over: answered, or withdrawn and its number another's since. (An
            // answer that doesn't say which it's for is taken as the last's.)
            if asked.is_some_and(|asked| {
                self.unanswered
                    .get(&id)
                    .is_none_or(|ask| ask.sequence != asked)
            }) {
                return;
            }
            match self.unanswered.remove(&id) {
                Some(Ask {
                    sequence,
                    open: true,
                    digest,
                }) => self.waiting.push_back((
                    Source::Answer {
                        asked: sequence,
                        digest,
                    },
                    write,
                )),
                Some(Ask {
                    sequence, digest, ..
                }) => self.replies.push(Reply {
                    at: None,
                    asked: sequence,
                    id,
                    digest,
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
        // The note and request share a position. A new value in the holder's
        // record proves the whole frame arrived, even before the agent replies.
        let write = match write {
            Write::Noted(line, meta, _) => {
                self.entries.push_back((at, Entry::Note(digests(&meta))));
                self.noted.extend(meta);
                Write::Line(line)
            }
            write => write,
        };
        match write {
            Write::Noted(line, _, _) | Write::Line(line) | Write::Answer(line, _) => match self.dialect.kind(&line) {
                Kind::Answer(id, _) => {
                    if let Source::Answer { asked, digest } = source {
                        self.replies.push(Reply {
                            at: Some(at),
                            asked,
                            id: id.to_string(),
                            digest,
                            line,
                        });
                    }
                }
                Kind::Initialize(id) => {
                    self.listing = Some((id.clone(), at));
                    self.entries.push_back((at, Entry::Request(id)));
                }
                Kind::Request(id) => self.entries.push_back((at, Entry::Request(id))),
                Kind::Other => self.entries.push_back((at, Entry::Told)),
            },
            Write::Note(meta) => {
                self.entries.push_back((at, Entry::Note(digests(&meta))));
                self.noted.extend(meta);
            }
            Write::Ack(sequence) => self.acknowledged = Some(sequence),
            Write::Unpin => self.unpinned = true,
            Write::Signal(signal) => self.signal = Some(signal),
            Write::End => self.ended = true,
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
                let answer = self.replies.swap_remove(index).again();
                self.waiting.push_back(answer);
            }
            return false;
        }
        self.moved |= !again;
        match self.dialect.kind(line) {
            Kind::Request(id) | Kind::Initialize(id) => self.asked(sequence, line, id),
            Kind::Answer(id, listed) => {
                let at = self.entries.iter().find_map(|(at, entry)| {
                    matches!(entry, Entry::Request(own) if *own == id).then_some(*at)
                });
                if let Some((own, before)) = &self.listing
                    && *own == id
                {
                    if let Some(listed) = listed {
                        self.listed(sequence, *before, listed);
                    }
                    self.listing = None;
                }
                if let Some(at) = at {
                    // The holder takes lines in order: everything before this one too.
                    self.taken(at);
                    self.untracked = false;
                }
                true
            }
            Kind::Other => true,
        }
    }

    /// The agent asked `id` on line `sequence`. Whether the adapter is to hear it.
    fn asked(&mut self, sequence: u64, line: &str, id: Value) -> bool {
        let ask = Ask {
            sequence,
            open: true,
            digest: Some(crate::hold::line_digest(line)),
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
        true
    }

    /// On line `sequence` the agent listed what it's still asking (Claude Code, answering the
    /// request that went at `before` over this connection). Those requests are open, heard or
    /// not: an answer kept for one goes now, and one an earlier connection may have lost goes
    /// again. An answer for any other never goes: its request is settled or withdrawn.
    fn listed(&mut self, sequence: u64, before: u64, listed: Vec<Value>) {
        let listed: HashSet<String> = listed.iter().map(Value::to_string).collect();
        let mut replied = HashSet::new();
        for reply in std::mem::take(&mut self.replies) {
            replied.insert(reply.id.clone());
            if reply.at.is_some_and(|sent| sent > before) {
                // It went after that was asked: still on its way.
                self.replies.push(reply);
            } else if listed.contains(&reply.id) {
                let answer = reply.again();
                self.waiting.push_back(answer);
            }
        }
        for id in listed.into_iter().filter(|id| !replied.contains(id)) {
            self.unanswered
                .entry(id)
                .and_modify(|ask| ask.open = true)
                .or_insert(Ask {
                    sequence,
                    open: true,
                    digest: None,
                });
        }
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
        self.listing = None;
        self.gap = Some((self.heard, through));
        for ask in self.unanswered.values_mut() {
            ask.open = false;
        }
        self.entries.clear();
        self.base = digests(meta).into_iter().collect();
        for (source, write) in std::mem::take(&mut self.waiting) {
            match (source, write) {
                (Source::Adapter, write) => self.waiting.push_back((Source::Adapter, write)),
                (Source::Answer { asked, digest }, Write::Line(line)) => {
                    let id = match self.dialect.kind(&line) {
                        Kind::Answer(id, _) => id.to_string(),
                        _ => String::new(),
                    };
                    self.replies.push(Reply {
                        at: None,
                        asked,
                        id,
                        digest,
                        line,
                    });
                }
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
            self.ended.then_some(Write::End),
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
