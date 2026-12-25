//! Work calls share the resident relay. The engine supplies local work facts and owns effects.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    time::Duration,
};

use kuvo_wire::{
    keys::{decode_exact, encode},
    mail::Envelope,
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, Notify},
    task::{JoinHandle, JoinSet},
    time::Instant,
};

use crate::{
    calls::{self, Answer, Calls, Came, Home, Outgoing, PeerState, Received, ReceivedAnswer, RemoteWork, Request, Taken},
    directory::{ComputerKey, RecordScope},
    outbox::{Delivered, Id},
    reach::Millis,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
    work_rows::{RowsByLead, Snapshots},
};

const WAIT: Duration = Duration::from_secs(20);
/// For a list across every computer: one that's this late is said not to answer, with what it
/// last told.
const LIST_WAIT: Duration = Duration::from_secs(5);
const RETRY_FAILED: Duration = Duration::from_millis(500);
const MAX_DEFERRED_CALLS: usize = 128;

#[derive(Debug)]
pub enum Outcome {
    Answer(Answer),
    Failed(String),
    /// `unreachable`: the relay said that computer isn't there (else it didn't answer in time).
    Away {
        kept: bool,
        sent: bool,
        unreachable: bool,
    },
    Offline {
        kept: bool,
    },
    Older,
}

struct Offer {
    wake: Option<oneshot::Sender<()>>,
    key: ComputerKey,
    lead: String,
    request: Request,
    keep: bool,
    quiet: bool,
    reply: oneshot::Sender<io::Result<Outcome>>,
    cancelled: Arc<AtomicBool>,
}

enum Command {
    Call(Box<Offer>),
    Rows(RowsByLead),
}

enum RentalStart {
    Sent(oneshot::Sender<()>),
    Waking,
}

struct Waiting {
    rental: Option<RentalStart>,
    id: Id,
    key: ComputerKey,
    until: Instant,
    keep: bool,
    reply: oneshot::Sender<io::Result<Outcome>>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct WorkHandle {
    send: mpsc::Sender<Command>,
    closed: Arc<Notify>,
    /// Wakes a rented computer on standby before a session is started there.
    rentals: Option<crate::ownership::Handle>,
}

struct CallDropped { cancelled: Arc<AtomicBool>, closed: Arc<Notify> }
impl Drop for CallDropped {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.closed.notify_one();
    }
}

impl WorkHandle {
    /// Sessions started on a rented computer on standby wake it first, through `rentals`.
    pub fn with_rentals(mut self, rentals: crate::ownership::Handle) -> Self {
        self.rentals = Some(rentals);
        self
    }

    /// The caller supplies its locally resolved lead and rules. Use `keep` for mutations whose
    /// answer can go to the lead's queue when the calling tool has gone away.
    pub async fn call(
        &self,
        key: ComputerKey,
        lead: String,
        request: Request,
        keep: bool,
        quiet: bool,
    ) -> io::Result<Outcome> {
        // A session started on a rented computer on standby wakes it, and goes once it answers:
        // never before, so it's never started twice. (One that doesn't wake in time is said to
        // be away, with nothing sent.) A move does once the person said yes, never to ask how it stands.
        let wakes = match request.tool {
            calls::Tool::StartSession | calls::Tool::Bots | calls::Tool::Settings => true,
            calls::Tool::Computers => request.args.get("do").is_some_and(|what| what == "move"),
            _ => false,
        };
        let rentals = self.rentals.as_ref().filter(|r| wakes && r.is_rental(&key));
        let feature = request.tool.feature();
        if let Some(rentals) = rentals && rentals.sleeping_rental(&key) {
            rentals.wake_and_wait(key, &[feature], crate::ownership::WakeStatus::WORK_WAITS).await;
        }
        let (wake, held) = oneshot::channel();
        let (reply, mut wait) = oneshot::channel();
        // A dropped tool request wakes its owner without checking every waiter on a timer.
        let cancelled = Arc::new(AtomicBool::new(false));
        let _closed = CallDropped { cancelled: cancelled.clone(), closed: self.closed.clone() };
        self.send
            .send(Command::Call(Box::new(Offer {
                wake: rentals.map(|_| wake),
                key,
                lead,
                request,
                keep,
                quiet,
                reply,
                cancelled,
            })))
            .await
            .map_err(|_| stopped())?;
        // A reachable guest can already have closed its gate. Ask the broker
        // from the waiting tool, leaving the shared relay free to receive
        // the answer. The journal retries the original ID throughout.
        if let Some(rentals) = rentals {
            let wake_if_held = async {
                if held.await.is_ok() {
                    rentals.wake_and_wait(key, &[feature], crate::ownership::WakeStatus::WORK_WAITS).await;
                }
            };
            tokio::select! {
                answer = &mut wait => return answer.map_err(|_| stopped())?,
                _ = wake_if_held => {}
            }
        }
        wait.await.map_err(|_| stopped())?
    }

    /// Publish a complete engine work snapshot. After an engine read error keep its previous
    /// snapshot. An empty successful snapshot clears the rows last told.
    pub async fn publish(&self, rows: RowsByLead) -> io::Result<()> {
        self.send
            .send(Command::Rows(rows))
            .await
            .map_err(|_| stopped())
    }
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "Remote work has stopped")
}

pub(crate) fn start(
    reader: Reader,
    relay: RelayHandle,
    work: Arc<dyn RemoteWork>,
) -> io::Result<(WorkHandle, JoinHandle<()>)> {
    let events = relay.subscribe().ok_or_else(stopped)?;
    let (send, offers) = mpsc::channel(16);
    let closed = Arc::new(Notify::new());
    let calls = Calls::open(reader.run.as_ref());
    let snapshots = Snapshots::open(reader.run.as_ref());
    let owner = Owner {
        reader,
        relay,
        work,
        calls,
        snapshots,
        waiting: BTreeMap::new(),
        away: BTreeSet::new(),
        incoming_lists: BTreeMap::new(),
        deferred: VecDeque::new(),
        jobs: Jobs::default(),
    };
    Ok((WorkHandle { send, closed: closed.clone(), rentals: None }, tokio::spawn(owner.run(events, offers, closed))))
}

struct Owner {
    reader: Reader,
    relay: RelayHandle,
    work: Arc<dyn RemoteWork>,
    calls: Calls,
    snapshots: Snapshots,
    waiting: BTreeMap<String, Waiting>,
    away: BTreeSet<ComputerKey>,
    incoming_lists: BTreeMap<ComputerKey, WorkAnnouncement>,
    deferred: VecDeque<DeferredCall>,
    jobs: Jobs,
}

/// What takes as long as an agent, a disk or a checkout does: done beside the relay's loop, so
/// the calls that wait there still get their answers, and give up in time.
#[derive(Default)]
struct Jobs {
    running: JoinSet<(Option<String>, Finished)>,
    /// What waits behind a running job of the same lane, in order. A lane is here while it's busy.
    lanes: BTreeMap<String, VecDeque<Job>>,
    /// The calls they're about: one that comes again meanwhile is passed by.
    calls: BTreeSet<String>,
}

enum Job {
    /// Another computer's call, to do here, and as it came: one that waited its turn is looked at
    /// again, as its session may be moving by then, or its computer removed.
    Do(Box<Taken>, serde_json::Value),
    /// An answer for a conversation here whose tool no longer waits for it.
    Tell(Box<Tell>),
}

struct Tell {
    /// As the conversation hears it: its letter, or the call that failed.
    letter: Id,
    lead: String,
    answer: Answer,
    of: Told,
}

enum Told {
    Answered { key: ComputerKey, call: Id },
    Failed,
}

enum Finished {
    Done(Box<Taken>, Came),
    Told(Box<Tell>, io::Result<()>),
}

impl Job {
    fn call(&self) -> &Id {
        match self {
            Self::Do(taken, _) => &taken.id,
            Self::Tell(tell) => tell.call(),
        }
    }

    /// Those that must go one after another: what one computer asks to have done (its Stop All
    /// stops what a start before it was still making), and what one conversation hears.
    fn lane(&self) -> Option<String> {
        match self {
            Self::Do(taken, _) if taken.reads() => None,
            Self::Do(taken, _) => Some(encode(&taken.key)),
            Self::Tell(tell) => Some(tell.lead.clone()),
        }
    }

    async fn run(self, work: Arc<dyn RemoteWork>) -> Finished {
        match self {
            Self::Do(taken, _) => {
                let came = taken.run(work.as_ref()).await;
                Finished::Done(taken, came)
            }
            Self::Tell(tell) => {
                let told = work.deliver(&tell.letter, &tell.lead, &tell.answer).await;
                if told.is_err() {
                    // (Before it's tried again.)
                    tokio::time::sleep(RETRY_FAILED).await;
                }
                Finished::Told(tell, told)
            }
        }
    }
}

impl Tell {
    fn call(&self) -> &Id {
        match &self.of {
            Told::Answered { call, .. } => call,
            Told::Failed => &self.letter,
        }
    }
}

impl Jobs {
    fn has(&self, call: &str) -> bool {
        self.calls.contains(call)
    }

    fn add(&mut self, job: Job, work: &Arc<dyn RemoteWork>) {
        if !self.calls.insert(job.call().as_str().into()) {
            return;
        }
        let lane = job.lane();
        if let Some(lane) = &lane {
            if let Some(behind) = self.lanes.get_mut(lane) {
                behind.push_back(job);
                return;
            }
            self.lanes.insert(lane.clone(), VecDeque::new());
        }
        self.start(lane, job, work);
    }

    fn start(&mut self, lane: Option<String>, job: Job, work: &Arc<dyn RemoteWork>) {
        let work = work.clone();
        self.running.spawn(async move { (lane, job.run(work).await) });
    }

    /// The next one to finish, and the lane it frees (`behind`); never, while none runs.
    async fn next(&mut self) -> (Option<String>, Finished) {
        let Some(ended) = self.running.join_next().await else {
            return std::future::pending().await;
        };
        let (lane, finished) = ended.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()));
        self.calls.remove(match &finished {
            Finished::Done(taken, _) => taken.id.as_str(),
            Finished::Told(tell, _) => tell.call().as_str(),
        });
        (lane, finished)
    }

    /// The job whose turn it is in a lane that's free, to start; the lane goes with its last.
    fn behind(&mut self, lane: &str) -> Option<Job> {
        let job = self.lanes.get_mut(lane).and_then(VecDeque::pop_front);
        if job.is_none() {
            self.lanes.remove(lane);
        }
        job
    }
}

#[derive(Clone, Copy)]
struct WorkAnnouncement {
    at: Millis,
    held: bool,
}

struct DeferredCall {
    key: ComputerKey,
    announcement: Millis,
    call: serde_json::Value,
}

impl Owner {
    async fn run(
        mut self,
        mut events: broadcast::Receiver<Arc<RelayEvent>>,
        mut offers: mpsc::Receiver<Command>,
        closed: Arc<Notify>,
    ) {
        let hub = kuvo_os::watch::WatchHub::default();
        let mut files = kuvo_os::watch::FileSet::new(hub.clone());
        let mut records = kuvo_os::watch::FileSet::new(hub);
        let run = self.reader.run.as_ref();
        files.set_targets(
            vec![run.join("work/homes.json"), run.join("moves/moved.json"), run.join("test-setup-clock.json")],
            vec![(run.join("outbox/sending"), false)],
        );
        records.set_targets(Vec::new(), vec![(run.join("work/call-results"), false), (run.join("work/call-answers"), false)]);
        let mut view = self.reader.view();
        let mut awaiting_announcement = unannounced_work(&self.reader, &view);
        let mut next = self.recover().await;
        // (Each arm that ends it breaks, so what's begun is finished and kept.)
        loop {
            let relevant = tokio::select! {
                offer = offers.recv() => match offer {
                    Some(Command::Call(offer)) => {
                        if let Err(error) = self.offer(&self.reader.view(), self.reader.now(), *offer) {
                            eprintln!("Remote work: {error}");
                        }
                        true
                    }
                    Some(Command::Rows(rows)) => { self.snapshots.update(rows); true }
                    None => break,
                },
                (lane, finished) = self.jobs.next() => {
                    self.finished(finished).await;
                    if let Some(lane) = lane { self.go_on(&lane).await; }
                    true
                }
                event = events.recv() => match event {
                    Ok(event) => {
                        self.remember_announcement(&event);
                        let relevant = self.relevant(&event);
                        if relevant {
                            self.drain_deferred().await;
                            if let Err(error) = self.event(&self.reader.view(), self.reader.now(), &event).await {
                                eprintln!("Remote work: {error}");
                            }
                        }
                        relevant
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => { self.calls.invalidate_results(); true },
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                change = self.reader.changed_or_agents_told() => {
                    if change.is_err() { break; }
                    let current = self.reader.view();
                    let unannounced = unannounced_work(&self.reader, &current);
                    let relevant = routing_changed(&view, &current) || unannounced != awaiting_announcement || !self.deferred.is_empty();
                    awaiting_announcement = unannounced;
                    view = current;
                    relevant
                }
                _ = files.changed() => true,
                _ = records.changed() => { self.calls.invalidate_results(); true }
                _ = closed.notified() => true,
                _ = wait_round(next) => true,
            };
            if relevant {
                self.drain_deferred().await;
                next = self.recover().await;
            }
        }
        // (What waits behind them comes again.)
        while !self.jobs.running.is_empty() {
            let (_, finished) = self.jobs.next().await;
            self.finished(finished).await;
        }
    }

    // Mail reaches the directory and work actors in the same relay order, but the
    // directory may not yet have published the release announcement preceding a call.
    fn remember_announcement(&mut self, event: &RelayEvent) {
        let RelayEvent::Mail { key, envelope, .. } = event else { return };
        let (agents, change) = (envelope.0.get("agents"), envelope.0.get("agentsDelta"));
        if agents.is_none() && change.is_none() { return }
        let view = self.reader.view();
        self.incoming_lists.retain(|key, pending| {
            view.roster.member(key).is_some() && view.announced.get(&encode(key)).is_none_or(|entry| entry.at < pending.at)
        });
        let Some(peer) = view.roster.member(key) else { return };
        let pending = self.incoming_lists.contains_key(key);
        if let Some((at, held)) = agents.and_then(|agents| view.incoming_work_announcement(peer, agents, self.reader.now(), pending))
            .or_else(|| view.changed_work_announcement(peer, change?, pending))
            && self.incoming_lists.get(key).is_none_or(|pending| at > pending.at)
        {
            self.incoming_lists.insert(*key, WorkAnnouncement { at, held });
        }
    }

    async fn drain_deferred(&mut self) {
        // One publication snapshot per pass, so a later call cannot overtake an
        // earlier one from the same sender as a publication arrives mid-pass.
        let view = self.reader.view();
        for _ in 0..self.deferred.len() {
            let mut pending = self.deferred.pop_front().expect("counted calls");
            let key = encode(&pending.key);
            if view.roster.member(&pending.key).is_none() {
                continue;
            }
            let published = view.announced.get(&key).map_or(0, |entry| entry.at);
            // A later trial announcement can arrive before the earlier confirmation is
            // published. Never release a deferred call into that known new trial.
            if let Some(latest) = self.incoming_lists.get(&pending.key).filter(|latest| latest.at > published) {
                if latest.held {
                    continue;
                }
                pending.announcement = pending.announcement.max(latest.at);
            }
            if published < pending.announcement {
                self.deferred.push_back(pending);
                continue;
            }
            if let Err(error) = self.take_call(&self.reader.view(), pending.key, pending.call, self.reader.now()).await {
                eprintln!("Remote work: {error}");
            }
        }
    }

    async fn take_call(&mut self, view: &View, key: ComputerKey, call: serde_json::Value, now: Millis) -> io::Result<()> {
        // Not taken while either computer is on trial, or when the sender is no longer a member.
        if view.roster.member(&key).is_none() || !view.work_admitted(&encode(&key)) {
            return Ok(());
        }
        // (One being done is answered once it is; past so many, one is left to come again.)
        if call["id"].as_str().is_some_and(|id| self.jobs.has(id)) || self.jobs.calls.len() >= MAX_DEFERRED_CALLS {
            return Ok(());
        }
        if let Some(job) = self.look_at(view, key, call, now).await {
            self.jobs.add(job, &self.work);
        }
        Ok(())
    }

    /// A call as things stand now: answered, or a job to do it.
    async fn look_at(&mut self, view: &View, key: ComputerKey, call: serde_json::Value, now: Millis) -> Option<Job> {
        match self.calls.take(key, call.clone(), now, &view.roster.name, |session| home(view, &self.reader, session, now)) {
            Received::Do(taken) => Some(Job::Do(Box::new(taken), call)),
            Received::Answered(replies) => {
                for reply in replies {
                    self.mail(view, key, reply).await;
                }
                None
            }
        }
    }

    /// The next job in a lane that's free: a call only if it may still be done.
    async fn go_on(&mut self, lane: &str) {
        while let Some(job) = self.jobs.behind(lane) {
            let id = job.call().as_str().to_owned();
            let job = match job {
                Job::Do(taken, call) => {
                    let (view, now) = (self.reader.view(), self.reader.now());
                    if view.roster.member(&taken.key).is_some() && view.work_admitted(&encode(&taken.key)) {
                        self.look_at(&view, taken.key, call, now).await
                    } else {
                        None
                    }
                }
                tell => Some(tell),
            };
            if let Some(job) = job {
                self.jobs.start(Some(lane.to_owned()), job, &self.work);
                return;
            }
            self.jobs.calls.remove(&id);
        }
    }

    async fn finished(&mut self, finished: Finished) {
        let (view, now) = (self.reader.view(), self.reader.now());
        let kept = match finished {
            Finished::Done(taken, came) => {
                let key = taken.key;
                let home = |session: &str| home(&view, &self.reader, session, now);
                match self.calls.done(*taken, came, now, &view.roster.name, home) {
                    Ok(replies) => {
                        for reply in replies {
                            self.mail(&view, key, reply).await;
                        }
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Finished::Told(tell, Ok(())) => match tell.of {
                Told::Answered { key, call } => self.accept(&view, key, &call, &tell.letter, tell.lead, now).await,
                Told::Failed => self.calls.finish(&tell.letter),
            },
            Finished::Told(_, Err(error)) => Err(error),
        };
        if let Err(error) = kept {
            eprintln!("Remote work: {error}");
        }
    }

    /// The answer to `call` has reached who it's for: kept, and its computer told so.
    async fn accept(&mut self, view: &View, key: ComputerKey, call: &Id, letter: &Id, lead: String, now: Millis) -> io::Result<()> {
        self.calls.accept_answer(key, call, lead, now)?;
        self.mail(view, key, calls::receipt(letter, None, now)).await;
        Ok(())
    }

    fn relevant(&self, event: &RelayEvent) -> bool {
        match event {
            RelayEvent::Connected(_) | RelayEvent::Disconnected(_) | RelayEvent::Unreachable(_) | RelayEvent::Gone { .. } => true,
            RelayEvent::Mail { key, envelope, .. } => self.away.contains(key)
                || ["call", "rows", "delivered", "letter"].iter().any(|field| envelope.0.contains_key(*field)),
            _ => false,
        }
    }

    async fn recover(&mut self) -> Option<Instant> {
        let now = self.reader.now();
        match self.round(&self.reader.view(), now).await {
            Ok(next) => {
                let from_disk = next.map(|at| Instant::now() + Duration::from_millis(at.saturating_sub(now).max(1) as u64));
                self.waiting.values().map(|call| call.until).chain(from_disk).min()
            }
            Err(error) => {
                eprintln!("Remote work: {error}");
                Some(Instant::now() + RETRY_FAILED)
            }
        }
    }

    fn offer(&mut self, view: &View, now: Millis, offer: Offer) -> io::Result<()> {
        if offer.cancelled.load(Ordering::Acquire) { return Ok(()); }
        let name = encode(&offer.key);
        let supported = view
            .announced
            .get(&name)
            .and_then(|entry| entry.features.as_ref())
            .is_some_and(|features| {
                features
                    .iter()
                    .any(|feature| feature == offer.request.tool.feature())
            });
        let status = admitted_state(view, offer.key);
        if !supported || matches!(status, PeerState::Unknown | PeerState::Removed) {
            let _ = offer.reply.send(Ok(Outcome::Older));
            return Ok(());
        }
        let wait = view.relay_connected && status == PeerState::Online;
        let keep = offer.keep && !offer.request.tool.waits();
        let away = status == PeerState::Away;
        // (Without a page it's looked through for one session: that waits as any call does.)
        let page = offer.request.tool == calls::Tool::ListSessions && offer.request.args.contains_key("page");
        let within = if page { LIST_WAIT } else { WAIT };
        if !wait && !keep {
            let _ = offer
                .reply
                .send(Ok(unavailable(view.relay_connected, false, away)));
            return Ok(());
        }
        let id =
            match self
                .calls
                .enqueue(offer.key, offer.lead, offer.request, wait, offer.quiet, now)
            {
                Ok(id) => id,
                Err(error) => {
                    let _ = offer.reply.send(Err(error));
                    return Ok(());
                }
            };
        if wait {
            self.waiting.insert(
                id.as_str().into(),
                Waiting {
                    rental: offer.wake.map(RentalStart::Sent),
                    id,
                    key: offer.key,
                    until: Instant::now() + within,
                    keep,
                    reply: offer.reply,
                    cancelled: offer.cancelled,
                },
            );
        } else {
            let _ = offer
                .reply
                .send(Ok(unavailable(view.relay_connected, true, away)));
        }
        Ok(())
    }

    async fn round(&mut self, view: &View, now: Millis) -> io::Result<Option<Millis>> {
        let expired: Vec<_> = self
            .waiting
            .values()
            .filter(|call| call.cancelled.load(Ordering::Acquire) || call.reply.is_closed() || Instant::now() >= call.until)
            .map(|call| call.id.clone())
            .collect();
        for id in expired {
            self.stop_waiting(&id, now, false)?;
        }
        let (sends, call_at) = self.calls.round(
            now,
            view.relay_connected,
            // (One mid-handover of the coding agents' bridge, or this one on a trial, waits.)
            |key| match admitted_state(view, key) {
                PeerState::Online | PeerState::Away if !self.reader.work_announced_to(&key) => PeerState::Held,
                state => state,
            },
            |session| home(view, &self.reader, session, now),
        )?;
        let mut retry = None;
        for send in sends {
            if let Err(error) = self.send(view, send).await {
                eprintln!("Delivering remote work: {error}");
                retry = Some(now.saturating_add(RETRY_FAILED.as_millis() as i64));
            }
        }
        let (rows, rows_at) = self
            .snapshots
            .round(view, now, |session| home(view, &self.reader, session, now))?;
        for (key, envelope) in rows {
            self.mail(view, key, envelope).await;
        }
        let (answers, answer_at) = self.calls.retry_answers(now, view.relay_connected, &view.roster.name)?;
        for (key, envelope) in answers {
            self.mail(view, key, envelope).await;
        }
        Ok([call_at, rows_at, answer_at, retry].into_iter().flatten().min())
    }

    fn stop_waiting(&mut self, id: &Id, now: Millis, unreachable: bool) -> io::Result<()> {
        if let Some(waiting) = self.waiting.remove(id.as_str()) {
            let sent = self.calls.sent(id);
            let kept = waiting.keep && !waiting.cancelled.load(Ordering::Acquire) && !waiting.reply.is_closed();
            self.calls.cancel_wait(id, kept, now)?;
            let _ = waiting.reply.send(Ok(Outcome::Away {
                kept,
                sent,
                unreachable,
            }));
        }
        Ok(())
    }

    async fn event(&mut self, view: &View, now: Millis, event: &RelayEvent) -> io::Result<()> {
        match event {
            RelayEvent::Unreachable(address) => {
                if let Some(peer) = view.roster.at_address(*address) {
                    self.away.insert(peer.key);
                    let waiting: Vec<_> = self
                        .waiting
                        .values()
                        .filter(|call| call.key == peer.key && !matches!(call.rental, Some(RentalStart::Waking)))
                        .map(|call| call.id.clone())
                        .collect();
                    for id in waiting {
                        self.stop_waiting(&id, now, true)?;
                    }
                }
            }
            RelayEvent::Mail { key, envelope, .. } if view.roster.member(key).is_some() => {
                if self.away.remove(key) {
                    self.calls.heard(*key, now);
                }
                if let Some(call) = envelope.0.get("call") {
                    let key_text = encode(key);
                    let announcement = self.incoming_lists.get(key).copied()
                        .filter(|pending| view.announced.get(&key_text).is_none_or(|entry| entry.at < pending.at));
                    // If a publication arrived since the preceding drain, queue behind any
                    // older call from this sender rather than overtaking it.
                    let older = self.deferred.iter().rev().find(|pending| pending.key == *key).map(|pending| pending.announcement);
                    if let Some(at) = announcement.map(|pending| pending.at).into_iter().chain(older).max() {
                        // Do not block other work while the directory writes the release facts.
                        // Calls are durable at their sender, so excess or repeated mail can try again.
                        let admitted = announcement.map_or_else(|| view.work_admitted(&key_text), |pending| !pending.held && view.local_work_admitted());
                        if admitted && self.deferred.len() < MAX_DEFERRED_CALLS
                            && call.get("id").and_then(serde_json::Value::as_str).is_some()
                            && !self.deferred.iter().any(|pending| pending.key == *key && pending.call["id"] == call["id"])
                        {
                            self.deferred.push_back(DeferredCall { key: *key, announcement: at, call: call.clone() });
                        }
                    } else {
                        self.take_call(view, *key, call.clone(), now).await?;
                    }
                }
                if let Some(rows) = envelope.0.get("rows")
                    && let Some(ack) = self.snapshots.receive(*key, rows.clone(), now)?
                {
                    self.mail(view, *key, ack).await;
                }
                if let Some(receipt) = decode::<Delivered>(envelope, "delivered") {
                    if !receipt.ok && receipt.retry == Some(true)
                        && let Some(call) = self.waiting.get_mut(receipt.id.as_str())
                        && call.key == *key && matches!(call.rental, Some(RentalStart::Sent(_)))
                        && let Some(RentalStart::Sent(wake)) = call.rental.replace(RentalStart::Waking)
                    {
                        call.until += crate::ownership::WakeStatus::WORK_WAITS.saturating_sub(WAIT);
                        let _ = wake.send(());
                    }
                    self.snapshots.acknowledge(*key, &receipt)?;
                    self.calls.answer_receipt(*key, &receipt)?;
                    if let Some(send) = self.calls.receipt(*key, &receipt)? {
                        self.send(view, send).await?;
                    }
                }
                if let Some(letter) = decode(envelope, "letter")
                    && let Some(answer) = self.calls.answer(*key, letter, now)
                {
                    self.answer(view, *key, now, answer).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn answer(
        &mut self,
        view: &View,
        key: ComputerKey,
        now: Millis,
        received: ReceivedAnswer,
    ) -> io::Result<()> {
        match received {
            ReceivedAnswer::Ack(ack) => self.mail(view, key, ack).await,
            ReceivedAnswer::New {
                call,
                letter,
                lead,
                mut answer,
                note,
                words,
            } => {
                // (Its conversation is being told it already.)
                if self.jobs.has(call.as_str()) {
                    return Ok(());
                }
                let heard = self.waiting.remove(call.as_str()).is_some_and(|waiter| {
                    if let Some(words) = words {
                        answer.text = words;
                    }
                    waiter.reply.send(Ok(Outcome::Answer(answer.clone()))).is_ok()
                });
                if note && !heard {
                    let of = Told::Answered { key, call };
                    self.jobs.add(Job::Tell(Box::new(Tell { letter, lead, answer, of })), &self.work);
                } else {
                    self.accept(view, key, &call, &letter, lead, now).await?;
                }
            }
        }
        Ok(())
    }

    async fn send(&mut self, view: &View, send: Outgoing) -> io::Result<()> {
        match send {
            // (Its answer is here, and its conversation is being told.)
            Outgoing::Mail { envelope, .. }
                if envelope.0.get("call").and_then(|call| call["id"].as_str()).is_some_and(|id| self.jobs.has(id)) => {}
            Outgoing::Mail { key, envelope } => self.mail(view, key, envelope).await,
            Outgoing::Failed(failure) if self.jobs.has(failure.id.as_str()) => {}
            Outgoing::Failed(failure) => {
                if let Some(waiter) = self.waiting.remove(failure.id.as_str()) {
                    let _ = waiter
                        .reply
                        .send(Ok(Outcome::Failed(failure.why().to_owned())));
                } else if failure.notifies() {
                    let computer = view
                        .roster
                        .member(&failure.key)
                        .map_or("another computer", |member| &member.name);
                    let answer = Answer::refused(failure.queued_words(computer));
                    let tell = Tell { letter: failure.id, lead: failure.lead, answer, of: Told::Failed };
                    self.jobs.add(Job::Tell(Box::new(tell)), &self.work);
                    return Ok(());
                }
                self.calls.finish(&failure.id)?;
            }
        }
        Ok(())
    }

    async fn mail(&self, view: &View, key: ComputerKey, envelope: Envelope) {
        if let Some(host) = view
            .roster
            .member(&key)
            .and_then(crate::directory::Member::host)
        {
            let _ = self.relay.sender.mail(host, envelope).await;
        }
    }
}

async fn wait_round(at: Option<Instant>) {
    match at {
        Some(at) => timer_fires::sleep_until(Timer::RemoteWorkRound, at).await,
        None => std::future::pending().await,
    }
}

/// Routing facts change independently of a peer's heartbeat, activity or update progress.
pub fn routing_changed(before: &View, after: &View) -> bool {
    let members = |view: &View| view.roster.members.iter().map(|peer| {
        let announced = view.announced.get(&encode(&peer.key));
        let features = announced.and_then(|a| a.features.clone());
        let moved = announced.into_iter().flat_map(|a| &a.moved)
            .map(|hint| (hint.session.clone(), hint.key.clone(), hint.at)).collect::<Vec<_>>();
        (peer.key, peer.address, peer.name.clone(), admitted_state(view, peer.key), features, moved)
    }).collect::<Vec<_>>();
    before.relay_connected != after.relay_connected
        || before.roster.here != after.roster.here
        || before.roster.name != after.roster.name
        || members(before) != members(after)
        || before.local.created.keys().ne(after.local.created.keys())
        || held_changed(before.local.list.as_ref(), after.local.list.as_ref())
        || !before.same_ownership_routes(after)
}

/// Whether the conversations this computer holds (those not away) differ between two of its lists:
/// only the rows changed between them are looked at, not every one (#5263, #5346).
fn held_changed(before: Option<&crate::lists::LocalList>, after: Option<&crate::lists::LocalList>) -> bool {
    let holds = |row: &std::sync::Arc<crate::lists::LocalSession>| row.facts.away != Some(true);
    match (before, after) {
        (None, None) => false,
        (Some(before), Some(after)) => {
            let (changed, gone) = after.sessions.changed_since(&before.sessions, std::sync::Arc::ptr_eq);
            changed.into_iter().any(|(id, row)| holds(row) != before.sessions.get(id.as_str()).is_some_and(holds))
                || gone.into_iter().any(|id| before.sessions.get(id.as_str()).is_some_and(holds))
        }
        (Some(list), None) | (None, Some(list)) => list.sessions.values().any(holds),
    }
}

fn decode<T: serde::de::DeserializeOwned>(envelope: &Envelope, field: &str) -> Option<T> {
    serde_json::from_value(envelope.0.get(field)?.clone()).ok()
}

fn unavailable(online: bool, kept: bool, unreachable: bool) -> Outcome {
    if online {
        Outcome::Away {
            kept,
            sent: false,
            unreachable,
        }
    } else {
        Outcome::Offline { kept }
    }
}

fn unannounced_work(reader: &Reader, view: &View) -> BTreeSet<ComputerKey> {
    view.roster.members.iter().filter(|peer| !reader.work_announced_to(&peer.key)).map(|peer| peer.key).collect()
}

// A release handoff keeps calls without sending the normal reach probe.
fn admitted_state(view: &View, key: ComputerKey) -> PeerState {
    match peer_state(view, key) {
        PeerState::Online | PeerState::Away if !view.work_admitted(&encode(&key)) => {
            PeerState::Held
        }
        state => state,
    }
}

fn peer_state(view: &View, key: ComputerKey) -> PeerState {
    if view.roster.member(&key).is_none() {
        PeerState::Removed
    } else if view
        .roster
        .member(&key)
        .and_then(crate::directory::Member::host)
        .is_none()
    {
        PeerState::Unknown
    } else if view.reach.away_since(&encode(&key)).is_some() {
        PeerState::Away
    } else {
        PeerState::Online
    }
}

fn home(view: &View, reader: &Reader, session: &str, now: Millis) -> Home {
    let ownership = &view.local.ownership;
    let entry = (RecordScope::Session, session.to_owned());
    if let Some(location) = ownership.journal.get(&entry) {
        let key = &location.key;
        let key = *ownership.replacements.get(key).unwrap_or(key);
        if view.roster.here != Some(key) {
            return Home::Peer(key);
        }
    }
    if ownership.frozen.contains(session) {
        return Home::Frozen;
    }
    if view.local.holds(session)
        || ownership.held.contains(&entry)
        || view.local.created.contains_key(session)
    {
        return Home::Local;
    }
    let known = view.moved(session, now).and_then(|key| decode_exact(&key));
    let recorded = calls::known_home(reader.run.as_ref(), session);
    match known.or(recorded) {
        Some(key) if view.roster.here == Some(key) => Home::Local,
        Some(key) if view.roster.member(&key).is_some() => Home::Peer(key),
        _ => Home::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        calls::{Admission, MailedCall, WorkFuture},
        directory::{Member, PreparedRelease, Roster},
        relay::{Config, Relay},
        session::{BoxHello, ComputerKind},
        setup_lists::{BridgeAdmission, controlled_reader},
    };
    use serde_json::{Value, json};
    use std::sync::atomic::AtomicUsize;

    /// Which conversations this computer holds changes with one come, gone, or away, not with a
    /// title, and is judged from the rows changed alone (#5346).
    #[test]
    fn the_conversations_held_change_only_as_one_comes_goes_or_is_away() {
        use crate::lists::{LocalList, LocalSession};
        use std::sync::Arc;
        let row = |title: &str, away: bool| {
            let mut facts = json!({"kind": "chat", "directory": "/scratch", "created": 1, "updated": 2, "title": title});
            if away {
                facts["away"] = json!(true);
            }
            Arc::new(serde_json::from_value::<LocalSession>(json!({"facts": facts})).unwrap())
        };
        let mut before = LocalList::default();
        for n in 0..500 {
            before.sessions.insert(format!("ses_{n:04}"), row("A conversation", false));
        }
        let changed = |change: &dyn Fn(&mut LocalList)| {
            let mut after = before.clone();
            change(&mut after);
            held_changed(Some(&before), Some(&after))
        };
        assert!(!changed(&|_| {}));
        assert!(!changed(&|list| { list.sessions.insert("ses_0100".into(), row("Renamed", false)); }));
        assert!(changed(&|list| { list.sessions.insert("ses_0100".into(), row("A conversation", true)); }));
        assert!(changed(&|list| { list.sessions.remove("ses_0499"); }));
        assert!(changed(&|list| { list.sessions.insert("ses_9999".into(), row("New", false)); }));
        assert!(!changed(&|list| { list.sessions.insert("ses_9999".into(), row("New, away", true)); }));
        assert!(held_changed(None, Some(&before)) && !held_changed(None, None));
    }

    struct Engine(AtomicUsize);

    impl RemoteWork for Engine {
        fn inspect<'a>(&'a self, _: ComputerKey, _: &'a MailedCall) -> WorkFuture<'a, Admission> {
            Box::pin(async { Ok(Admission::Ready) })
        }
        fn apply<'a>(&'a self, _: ComputerKey, _: &'a MailedCall) -> WorkFuture<'a, Answer> {
            Box::pin(async {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(Answer { text: "Stopped".into(), refused: false, started_session: None, answered_session: None })
            })
        }
        fn deliver<'a>(&'a self, _: &'a Id, _: &'a str, _: &'a Answer) -> WorkFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    async fn file_changed(path: &std::path::Path, ready: impl Fn() -> bool) {
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_targets(vec![path.to_owned()], Vec::new());
        while !ready() { files.changed().await; }
    }

    #[tokio::test]
    async fn calls_wait_for_the_preceding_confirmation_to_be_published() {
        for changed in [false, true] {
            calls_wait_for_a_confirmation(changed).await;
        }
    }

    async fn calls_wait_for_a_confirmation(changed: bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            let run = tempfile::tempdir().unwrap();
            let key = [2; 32];
            let now = 1_800_000_000_000;
            let bridge = PreparedRelease { version: "0.8.0-beta.49".into(), sha256: "bridge".into() };
            let member = Member { id: None, key, address: None, name: "Returning".into(), kind: ComputerKind::Machine };
            let (reader, published) = controlled_reader(run.path().to_owned(), Roster {
                here: Some([1; 32]), main: Some([1; 32]), name: "Main".into(), members: vec![member.clone()],
            }, BridgeAdmission { release: bridge.clone(), local_trial: false }, now);
            let trial = json!({"at":now - 1, "list":[], "computer":{
                "kuvo":bridge.version, "releaseTarget":"mac", "installedSha256":bridge.sha256,
                "switching":{"version":"0.8.0", "sha256":"rust"},
            }});
            let confirmed = json!({"at":now, "list":[], "computer":{"kuvo":"0.8.0", "releaseTarget":"mac", "installedSha256":"rust"}});
            let mut view = (*reader.view()).clone();
            let announcement = view.incoming_announcement(&member, trial, now).unwrap();
            Arc::make_mut(&mut view.announced).insert(encode(&key), announcement);
            assert!(!view.work_admitted(&encode(&key)));
            published.send_replace(Arc::new(view.clone()));

            // The external engine and authenticated peer are stand-ins. Only directory
            // publication is controlled; the real remote-work actor, disk and watch are used.
            let relay = Relay::start(Config {
                url: "ws://127.0.0.1:0".into(), secret: [1; 32], key: [3; 32], grants: Default::default(),
                peers: vec![], legacy_enrollers: vec![], hello: BoxHello {
                    v: 1, name: "Main".into(), app: "test".into(), kind: ComputerKind::Machine, engine: None,
                },
            });
            let engine = Arc::new(Engine(AtomicUsize::new(0)));
            let owner = Owner {
                reader, relay: relay.handle(), work: engine.clone(), calls: Calls::open(run.path()),
                snapshots: Snapshots::open(run.path()), waiting: BTreeMap::new(), away: BTreeSet::new(),
                incoming_lists: BTreeMap::new(), deferred: VecDeque::new(), jobs: Jobs::default(),
            };
            let (events, receiving) = broadcast::channel(16);
            let (offers, offered) = mpsc::channel(1);
            let worker = tokio::spawn(owner.run(receiving, offered, Arc::new(Notify::new())));
            let mail = |fields: Value| {
                events.send(Arc::new(RelayEvent::Mail {
                    from: [8; 16], key, envelope: Envelope(fields.as_object().unwrap().clone()), received: tokio::time::Instant::now(),
                })).unwrap();
            };
            let stop = |id: &str| json!({"call":{"id":id,"from":"ses_lead","at":now,"made":now,
                "tool":"stop_session","args":{"session":"ses_child"},"as":{"name":"Lead","free":true,"rules":[]}}});
            // (The confirmation comes whole, or as what changed since the trial's announcement.)
            let confirmation = if changed { json!({"agentsDelta":{"base":now - 1,"at":now,"delta":{}}}) } else { json!({"agents":confirmed}) };
            let before = "cal_beforeConfirmation";
            let after = "cal_afterConfirmation0";
            mail(stop(before));
            mail(confirmation);
            mail(stop(after));
            // A row snapshot written by the same actor proves it has handled both calls
            // while the directory still reports the old trial. No timer or race with the writer.
            mail(json!({"rows":{"id":"rws_afterCalls","at":now,"leads":{}}}));
            let rows = run.path().join("work/elsewhere").join(format!("{}.json", encode(&key)));
            file_changed(&rows, || rows.is_file()).await;
            assert_eq!(engine.0.load(Ordering::Relaxed), 0);
            let result = |id: &str| run.path().join("work/call-results").join(format!("{id}.json"));
            assert!(!result(before).exists());
            assert!(!result(after).exists());

            let announcement = view.incoming_announcement(&member, confirmed, now).unwrap();
            Arc::make_mut(&mut view.announced).insert(encode(&key), announcement);
            assert!(view.work_admitted(&encode(&key)));
            published.send_replace(Arc::new(view));
            let done = result(after);
            file_changed(&done, || done.is_file()).await;
            assert_eq!(engine.0.load(Ordering::Relaxed), 1);
            assert!(!result(before).exists());
            drop(offers);
            worker.await.unwrap();
        }).await.expect("the remote-work actor should resume on publication without another packet");
    }
}
