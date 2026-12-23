//! Each chat owns its record and transcript in one task. A bot's turn, in its own
//! conversation, runs in another task, so the owner can take Stop, Undo or a new message
//! meanwhile.
use super::{
    changes, clock,
    discussion::{Discussion, Next, Outcome},
    rules,
    store::{Kept, Kind, Message, Pasted, RemoteSettlement, RemoteTurning, Status, Store, Turning, WorkSource},
    view::{self, Member, State},
    voice::{Port, Posted, Progress, Told, Watch},
};
use crate::bots::job::stamp;
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub kept: Arc<Kept>,
    pub state: State,
}

#[derive(Clone)]
pub struct Chat {
    commands: mpsc::Sender<Command>,
    snapshot: watch::Receiver<Arc<Snapshot>>,
}

impl Chat {
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.borrow().clone()
    }
    pub fn changes(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.snapshot.clone()
    }
    pub async fn ask(&self, request: Request) -> Result<Value, changes::Error> {
        let (answer, read) = oneshot::channel();
        self.commands
            .send(Command::Request(request, answer))
            .await
            .map_err(|_| missing())?;
        read.await.map_err(|_| missing())?
    }
}

type Reply = Result<Value, changes::Error>;
type Answer = oneshot::Sender<Reply>;

pub enum Request {
    Edit {
        given: Value,
        members: Vec<Member>,
        zone: TimeZone,
    },
    Send {
        text: String,
        named: Option<String>,
        /// What was pasted in `text`, as the client gave it (`Pasted::kept` reads it).
        pasted: Option<Value>,
    },
    Stop,
    KeepGoing,
    Viewed,
    Undo(String),
    Delete,
    Hold,
    Activate,
    Replace(Kept),
    Release(Option<String>),
    StartWork(String),
    ForgetBot(String),
    Review {
        operation: String,
        decision: super::store::ReviewDecision,
    },
    /// One quiet line of the box's own (what you answered a bot's ask with), which its bots don't
    /// read.
    Note(String),
}

enum Command {
    Request(Request, Answer),
    RemoteState {
        generation: u64,
        state: super::peer::State,
    },
    RemoteFinished {
        generation: u64,
        result: io::Result<super::peer::Answer>,
    },
    Progress {
        generation: u64,
        progress: Progress,
    },
    Held {
        task: String,
        ticket: u64,
        bot: String,
        stopped: bool,
    },
    Report {
        wrap_up: String,
        task: String,
        ticket: u64,
        result: io::Result<rules::Said>,
    },
    Finished {
        generation: u64,
        result: io::Result<rules::Said>,
    },
}

struct Turn {
    generation: u64,
    bot: String,
    guest: bool,
    wrap_up: bool,
    round: u64,
    cancel: CancellationToken,
    /// The chat's last message as the bot is told it: what it has heard once it reads it.
    heard: Option<String>,
    /// Asked of its bot's own computer: which, and the turn's id there.
    remote: Option<(kuvo_peers::directory::ComputerKey, String)>,
}

struct Runner {
    home: PathBuf,
    store: Store,
    kept: Kept,
    state: State,
    voices: Arc<dyn Port>,
    commands: mpsc::WeakSender<Command>,
    snapshot: watch::Sender<Arc<Snapshot>>,
    discussion: Option<Discussion>,
    turn: Option<Turn>,
    generation: u64,
    epoch: u64,
    zone: TimeZone,
    changed: Option<watch::Sender<u64>>,
    working: BTreeMap<String, (u64, CancellationToken)>,
    notices: Option<crate::notices::Notices>,
    meeting_start: Option<String>,
    persistence_fault: Option<String>,
    network: Option<super::peer::Network>,
}

fn missing() -> changes::Error {
    changes::Error {
        status: http::StatusCode::NOT_FOUND,
        message: "No such chat.".into(),
    }
}
fn unavailable(error: impl std::fmt::Display) -> changes::Error {
    changes::Error {
        status: http::StatusCode::SERVICE_UNAVAILABLE,
        message: error.to_string(),
    }
}
fn conflict(message: &str) -> changes::Error {
    changes::Error {
        status: http::StatusCode::CONFLICT,
        message: message.into(),
    }
}

pub fn start(home: PathBuf, kept: Kept, voices: Arc<dyn Port>, zone: TimeZone) -> Chat {
    start_notifying(home, kept, voices, zone, None, None, None)
}

pub fn start_notifying(
    home: PathBuf,
    mut kept: Kept,
    voices: Arc<dyn Port>,
    zone: TimeZone,
    changed: Option<watch::Sender<u64>>,
    notices: Option<crate::notices::Notices>,
    network: Option<super::peer::Network>,
) -> Chat {
    let mut persistence_fault = None;
    if kept.record.talking || kept.record.paused {
        kept.record.talking = false;
        kept.record.paused = true;
        if let Err(error) = Store::new(&home).save_record(&kept.record) {
            eprintln!("Kuvo could not keep interrupted group state: {error}");
            persistence_fault = Some(error.to_string());
        }
    }
    let (commands, read) = mpsc::channel(32);
    // On restart an interrupted discussion waits for Keep Going; if it has a
    // durable turning marker the bot's answer is followed, not asked again.
    let state = State {
        paused: kept.record.paused || kept.record.talking || kept.record.restore_review,
        ..State::default()
    };
    let (snapshot, tell) = watch::channel(Arc::new(Snapshot {
        kept: Arc::new(kept.clone()),
        state: state.clone(),
    }));
    let runner = Runner {
        store: Store::new(&home),
        home,
        kept,
        state,
        voices,
        commands: commands.downgrade(),
        snapshot,
        discussion: None,
        turn: None,
        generation: 0,
        epoch: 0,
        zone,
        changed,
        working: BTreeMap::new(),
        notices,
        meeting_start: None,
        persistence_fault,
        network,
    };
    tokio::spawn(runner.run(read));
    Chat {
        commands,
        snapshot: tell,
    }
}

impl Runner {
    async fn run(mut self, mut read: mpsc::Receiver<Command>) {
        if self.persistence_fault.is_none()
            && (self.kept.record.turning.is_some() || self.kept.record.remote_turning.is_some())
            && self.kept.record.visible()
            && !self.kept.record.restore_review
        {
            if let Err(error) = self.recover() { self.persistence_failed(&error); }
        }
        if self.persistence_fault.is_none() {
            let pending = if self.turn.is_none() { self.commit_handout() } else { Ok(()) };
            if let Err(error) = pending.and_then(|()| self.resume_work()) {
                self.persistence_failed(&error);
            } else {
                self.publish();
            }
        }
        loop {
            let due = self.next_meeting();
            let delay = due.map_or(Duration::from_secs(86400), |due| {
                Duration::from_secs(due.saturating_sub(kuvo_store::now_secs()).max(0) as u64)
            });
            tokio::select! {
                command = read.recv() => {
                    let Some(command) = command else { break };
                    match command {
                        Command::Request(request,answer) => {
                            let deleting = matches!(request,Request::Delete|Request::Release(_));
                            let reply = self.request(request).await;
                            let done = deleting && reply.is_ok();
                            let _ = answer.send(reply);
                            if done { break; }
                        }
                        Command::RemoteState { generation, state } => {
                            let done = self.remote_state(generation, state);
                            self.unless_failed(done);
                        }
                        Command::RemoteFinished { generation, result } => {
                            let done = self.remote_finished(generation, result).await;
                            self.unless_failed(done);
                        }
                        Command::Progress { generation, progress } => {
                            let done = self.progress(generation, progress);
                            self.unless_failed(done);
                        }
                        Command::Finished { generation, result } => {
                            let done = self.finished(generation, result).await;
                            self.unless_failed(done);
                        }
                        Command::Held { task, ticket, bot, stopped } => {
                            if self.is_working(&task, ticket) {
                                self.work_held(bot, stopped);
                            }
                        }
                        Command::Report { wrap_up, task, ticket, result } => {
                            if self.is_working(&task, ticket) {
                                let done = self.report(&wrap_up, &task, result);
                                self.unless_failed(done);
                            }
                        }
                    }
                }
                _ = tokio::time::sleep(delay), if due.is_some() => {
                    if let Err(error) = self.meeting().await { self.persistence_failed(&error); }
                }
            }
        }
        if let Some(turn) = self.turn.take() {
            turn.cancel.cancel();
        }
        for (_, (_, cancel)) in self.working {
            cancel.cancel();
        }
    }

    /// A step that couldn't keep what it changed holds the chat.
    fn unless_failed(&mut self, done: io::Result<()>) {
        if let Err(error) = done {
            self.persistence_failed(&error);
        }
    }

    /// Whether part `task` is still the one handed out as `ticket`, not one since replaced.
    fn is_working(&self, task: &str, ticket: u64) -> bool {
        self.working.get(task).is_some_and(|(current, _)| *current == ticket)
    }

    /// The bot working on a part was stopped in its own conversation (true), or let go on.
    fn work_held(&mut self, bot: String, stopped: bool) {
        self.state.stopped.retain(|id| id != &bot);
        if stopped {
            self.state.stopped.push(bot);
        }
        self.publish();
    }

    fn publish(&self) {
        let working = self.kept.messages.iter().any(|message| {
            message.tasks.as_ref().is_some_and(|tasks| {
                tasks.iter().any(|task| {
                    matches!(
                        task.state,
                        super::store::TaskState::Working | super::store::TaskState::Waiting
                    )
                })
            })
        });
        let awake = self.kept.record.status == Status::Active
            && (self.kept.record.group.meeting.is_some()
                || self.turn.is_some()
                || self.discussion.is_some()
                || working);
        if let Err(error) = self.store.set_awake(&self.kept.record.group.id, awake) {
            eprintln!("Kuvo could not keep group activity: {error}");
        }
        self.snapshot.send_replace(Arc::new(Snapshot {
            kept: Arc::new(self.kept.clone()),
            state: self.state.clone(),
        }));
        if let Some(changed) = &self.changed {
            changed.send_modify(|version| *version += 1);
        }
    }

    fn publish_activity(&self) {
        let kept = self.snapshot.borrow().kept.clone();
        self.snapshot.send_replace(Arc::new(Snapshot {
            kept,
            state: self.state.clone(),
        }));
    }

    /// A failed write fences this actor off from all further changes until it can
    /// reload its durable record and transcript. Followers can be reattached
    /// from those records rather than starting work again from unkept state.
    fn persistence_failed(&mut self, error: &io::Error) {
        eprintln!("Kuvo could not keep group chat {}: {error}", self.kept.record.group.id);
        self.persistence_fault = Some(error.to_string());
        if let Some(turn) = self.turn.take() {
            turn.cancel.cancel();
        }
        for (_, (_, cancel)) in std::mem::take(&mut self.working) {
            cancel.cancel();
        }
        self.discussion = None;
        self.meeting_start = None;
        self.state = State { paused: true, ..State::default() };
        self.publish_activity();
        if let Some(changed) = &self.changed {
            changed.send_modify(|version| *version += 1);
        }
    }

    fn reload_after_fault(&mut self) -> io::Result<()> {
        let Some(fault) = &self.persistence_fault else { return Ok(()) };
        let kept = self.store.read_owner(&self.kept.record.group.id)?
            .ok_or_else(|| io::Error::other(format!("The group could not be reloaded after a failed save: {fault}")))?;
        self.kept = kept;
        self.state = State { paused: true, ..State::default() };
        self.persistence_fault = None;
        let result = if self.kept.record.visible() && !self.kept.record.restore_review {
            self.recover().and_then(|()| {
                if self.turn.is_none() { self.commit_handout()?; }
                self.resume_work()
            })
        } else {
            Ok(())
        };
        if let Err(error) = result {
            self.persistence_failed(&error);
            return Err(error);
        }
        self.publish();
        Ok(())
    }

    fn save(&self) -> io::Result<()> {
        self.store.save_record(&self.kept.record)
    }

    fn append(&mut self, message: Message) -> io::Result<()> {
        self.kept.messages.push(message);
        if let Err(error) = self
            .store
            .save_messages(&self.kept.record.group.id, &self.kept.messages)
        {
            self.kept.messages.pop();
            return Err(error);
        }
        self.publish();
        Ok(())
    }

    fn new_message(
        text: String,
        kind: Kind,
        author: Option<String>,
        named: Option<String>,
    ) -> io::Result<Message> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
        // The UUID layout of earlier group files.
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let id = hex::encode(bytes);
        let id = format!(
            "gm_{}-{}-{}-{}-{}",
            &id[..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..]
        );
        Ok(Message {
            id,
            text,
            kind,
            author,
            named,
            time: stamp(),
            steps: None,
            tasks: None,
            report: None,
            pasted: Vec::new(),
            other: BTreeMap::new(),
        })
    }

    fn members(&self) -> Vec<Member> {
        view::members(&self.home, self.network.as_ref())
    }
    fn participants(&self) -> Vec<super::peer::Participant> {
        self.kept
            .record
            .group
            .members
            .iter()
            .filter_map(|id| {
                if let Some(bot) = crate::bots::here::BotHere::read(&self.home.join("bots"), id) {
                    Some(super::peer::Participant {
                        id: id.clone(),
                        name: bot.name().into(),
                        job: crate::bots::job::job_of(&bot, false).line,
                    })
                } else {
                    self.network
                        .as_ref()?
                        .bot(id)
                        .map(|bot| super::peer::Participant {
                            id: bot.id,
                            name: bot.name,
                            job: bot.job,
                        })
                }
            })
            .collect()
    }

    /// A seat from before bots spoke in their own conversations, deleted where it lives.
    fn retire_seat(&self, bot: String, seat: String, box_key: Option<String>) {
        let group = self.kept.record.group.id.clone();
        if let Some(key) = box_key.and_then(|key| kuvo_wire::keys::decode_exact(&key))
            && let Some(network) = &self.network
        {
            network.drop_seat(key, seat, bot, group);
        } else {
            let voices = self.voices.clone();
            tokio::spawn(async move {
                let _ = voices.retire(&seat, &group, &bot).await;
            });
        }
    }

    fn active(&self) -> Reply {
        if self.kept.record.restore_review {
            Err(conflict(
                "Review the recovered group work before starting this chat.",
            ))
        } else if self.kept.record.status != Status::Active {
            Err(conflict("That chat is moving."))
        } else {
            Ok(json!({}))
        }
    }

    async fn request(&mut self, request: Request) -> Reply {
        self.reload_after_fault().map_err(unavailable)?;
        let reply = self.request_inner(request).await;
        // All IO failures on request paths, including writes that have already
        // changed self.kept, use the same fence as background failures.
        if let Err(error) = &reply
            && error.status == http::StatusCode::SERVICE_UNAVAILABLE
        {
            self.persistence_failed(&io::Error::other(error.message.clone()));
        }
        reply
    }

    async fn request_inner(&mut self, request: Request) -> Reply {
        match request {
            Request::Review {
                operation,
                decision,
            } => {
                let receipt = self
                    .store
                    .finish_review(&mut self.kept, &operation, decision, &stamp())
                    .map_err(unavailable)?
                    .ok_or_else(|| conflict("This group has no matching review to finish."))?;
                self.state.paused = false;
                self.commit_handout().map_err(unavailable)?;
                self.resume_work().map_err(unavailable)?;
                self.publish();
                Ok(json!(receipt))
            }
            Request::Hold => {
                if self.kept.record.restore_review {
                    return self.active();
                }
                if self.kept.messages.iter().flat_map(|message| message.tasks.iter().flatten())
                    .any(|task| task.state == super::store::TaskState::Working
                        && task.prompt.as_deref().is_some_and(|prompt| prompt.starts_with("peer:")))
                {
                    return Err(conflict("Wait for the work on another computer to finish before moving this chat."));
                }
                self.quiesce().map_err(unavailable)?;
                self.store
                    .save_messages(&self.kept.record.group.id, &self.kept.messages)
                    .map_err(unavailable)?;
                let mut record = self.kept.record.clone();
                record.status = Status::Held;
                self.store.save_record(&record).map_err(unavailable)?;
                self.kept.record = record;
                self.publish();
                Ok(json!({"group":self.kept.record.group,"messages":self.kept.messages}))
            }
            Request::Activate => {
                if self.kept.record.restore_review {
                    return self.active();
                }
                let mut record = self.kept.record.clone();
                record.status = Status::Active;
                // Even a retried activation re-syncs the durable record.
                self.store.save_record(&record).map_err(unavailable)?;
                self.kept.record = record;
                self.resume_work().map_err(unavailable)?;
                self.publish();
                Ok(json!({}))
            }
            Request::Replace(kept) => {
                if self.kept.record.restore_review {
                    return self.active();
                }
                self.quiesce().map_err(unavailable)?;
                self.store.replace(&self.kept, &kept).map_err(unavailable)?;
                self.kept = kept;
                self.state = State::default();
                self.resume_work().map_err(unavailable)?;
                self.publish();
                Ok(json!({}))
            }
            Request::Release(operation) => {
                if self.kept.record.restore_review {
                    return self.active();
                }
                if operation.as_ref().is_some_and(|operation| {
                    self.kept.record.move_import.as_ref() != Some(operation)
                }) {
                    return Err(missing());
                }
                self.quiesce().map_err(unavailable)?;
                self.store
                    // The trash record stores a full timestamp.
                    .trash(&self.kept.record.group.id, Timestamp::now())
                    .map_err(unavailable)?;
                // Move release keeps seats where their bots live. Delete is the
                // only operation that discards them.
                Ok(json!({}))
            }
            Request::Viewed => {
                if self.kept.record.restore_review {
                    return self.active();
                }
                self.kept.record.group.viewed = Some(stamp());
                self.save().map_err(unavailable)?;
                self.publish();
                Ok(json!({}))
            }
            Request::Edit {
                given,
                members,
                zone,
            } => {
                self.active()?;
                let edited = changes::edit(
                    &self.kept.record,
                    &given,
                    &members,
                    &zone,
                    kuvo_store::now_secs(),
                )?;
                let mut record = self.kept.record.clone();
                if record.group.members != edited.group.members {
                    record.pending_handout = None;
                }
                record.group = edited.group;
                self.store.save_record(&record).map_err(unavailable)?;
                self.kept.record = record;
                self.zone = zone;
                if self.turn.as_ref().is_some_and(|turn| {
                    !turn.guest && !self.kept.record.group.members.contains(&turn.bot)
                }) {
                    self.cancel_turn().map_err(unavailable)?;
                }
                for (bot, seat) in edited.leaving {
                    let key = self
                        .kept
                        .record
                        .group
                        .seat_boxes
                        .as_ref()
                        .and_then(|boxes| boxes.get(&bot))
                        .cloned();
                    self.retire_seat(bot, seat, key);
                }
                self.publish();
                self.next().map_err(unavailable)?;
                Ok(json!({"group":view::listed(&self.kept,&members,&self.state)}))
            }
            Request::Send { text, named, pasted } => {
                self.active()?;
                let given = text;
                let text = given.trim().to_owned();
                if text.is_empty() {
                    return Err(changes::Error {
                        status: http::StatusCode::BAD_REQUEST,
                        message: "Nothing to send.".into(),
                    });
                }
                let pasted = Pasted::kept(pasted.as_ref(), &given, &text);
                let mut message =
                    Self::new_message(text, Kind::Message, None, named).map_err(unavailable)?;
                message.pasted = pasted;
                self.append(message).map_err(unavailable)?;
                // A bot answering now hears it on its next turn.
                self.begin(false).map_err(|error| unavailable(format!("The message was kept, but the discussion couldn't start: {error}. Once storage is available, use Keep Going to continue.")))?;
                Ok(json!({}))
            }
            Request::Stop => {
                self.active()?;
                self.stop().map_err(unavailable)?;
                Ok(json!({}))
            }
            Request::Note(text) => {
                self.active()?;
                let message = Self::new_message(text, Kind::Note, None, None).map_err(unavailable)?;
                self.append(message).map_err(unavailable)?;
                Ok(json!({}))
            }
            Request::KeepGoing => {
                self.active()?;
                if self.discussion.is_none() && self.turn.is_none() {
                    self.begin(true).map_err(unavailable)?;
                }
                Ok(json!({}))
            }
            Request::Undo(id) => {
                self.active()?;
                if let Some(text) = self.kept.record.group.undo_receipts.get(&id) {
                    if self.kept.messages.iter().any(|message| message.id == id) {
                        return Err(conflict("The group still contains the retracted message; no newer messages were removed."));
                    }
                    return Ok(json!({"text":text}));
                }
                if !self.kept.messages.iter().any(|message| message.id == id) {
                    return Err(missing());
                }
                self.stop().map_err(unavailable)?;
                let text = self
                    .store
                    .undo(&mut self.kept, &id)
                    .map_err(unavailable)?
                    .ok_or_else(missing)?;
                self.cancel_missing_work();
                self.publish();
                Ok(json!({"text":text}))
            }
            Request::ForgetBot(bot) => {
                self.active()?;
                if !self.kept.record.group.members.contains(&bot) {
                    self.store.save_record(&self.kept.record).map_err(unavailable)?;
                    return Ok(json!({}));
                }
                let mut record = self.kept.record.clone();
                record.group.members.retain(|id| id != &bot);
                record.pending_handout = None;
                let seat = record.group.seats.remove(&bot);
                record.group.heard.remove(&bot);
                if let Some(retracted) = &mut record.group.retracted {
                    retracted.remove(&bot);
                }
                let key = record
                    .group
                    .seat_boxes
                    .as_mut()
                    .and_then(|boxes| boxes.remove(&bot));
                if let Some(seat) = seat.as_ref()
                    && let Some(seats) = &mut record.group.agent_seats
                {
                    seats.retain(|id| id != seat);
                }
                self.store.save_record(&record).map_err(unavailable)?;
                self.kept.record = record;
                if self.turn.as_ref().is_some_and(|turn| turn.bot == bot) {
                    self.cancel_turn().map_err(unavailable)?;
                }
                if let Some(seat) = seat {
                    self.retire_seat(bot, seat, key);
                }
                self.publish();
                self.next().map_err(unavailable)?;
                Ok(json!({}))
            }
            Request::StartWork(message) => {
                self.active()?;
                self.start_work(&message).map_err(unavailable)?;
                Ok(json!({}))
            }
            Request::Delete => {
                self.active()?;
                self.stop().map_err(unavailable)?;
                self.store
                    // The trash record stores a full timestamp.
                    .trash(&self.kept.record.group.id, Timestamp::now())
                    .map_err(unavailable)?;
                for (bot, seat) in &self.kept.record.group.seats {
                    let key = self
                        .kept
                        .record
                        .group
                        .seat_boxes
                        .as_ref()
                        .and_then(|boxes| boxes.get(bot))
                        .cloned();
                    self.retire_seat(bot.clone(), seat.clone(), key);
                }
                Ok(json!({}))
            }
        }
    }

    fn name(&self, id: Option<&str>) -> String {
        id.map_or_else(
            || "User".into(),
            |id| {
                self.members()
                    .into_iter()
                    .find(|bot| bot.id == id)
                    .map(|bot| bot.name)
                    .unwrap_or_else(|| "A bot that left".into())
            },
        )
    }

    fn begin(&mut self, resumed: bool) -> io::Result<()> {
        let resumed = resumed || self.state.paused;
        let mut record = self.kept.record.clone();
        record.paused = false;
        record.talking = true;
        // A new round no longer uses the lead's hand-out for the previous one.
        record.pending_handout = None;
        self.store.save_record(&record)?;
        self.kept.record = record;
        self.epoch += 1;
        self.state.paused = false;
        self.state.discussing = true;
        if let Some(discussion) = &mut self.discussion {
            discussion.asked(self.epoch);
        } else {
            self.discussion = Some(Discussion::new(
                self.epoch,
                resumed,
                self.kept
                    .messages
                    .last()
                    .is_some_and(|m| m.kind == Kind::Meeting),
            ));
        }
        self.publish();
        self.next()
    }

    /// A durable Stop intent precedes the outbox entry, which in turn precedes
    /// retiring the turn. Recovery never reissues an intentionally stopped turn.
    fn stop_remote(&mut self, mut remote: RemoteTurning) -> io::Result<()> {
        let network = self.network.as_ref()
            .ok_or_else(|| io::Error::other("The group peer connection is unavailable."))?;
        let key = kuvo_wire::keys::decode_exact::<32>(&remote.peer)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "The saved group peer is not a computer key."))?;
        if !remote.stopping {
            remote.stopping = true;
            let mut record = self.kept.record.clone();
            record.remote_turning = Some(remote.clone());
            self.store.save_record(&record)?;
            self.kept.record = record;
        }
        network.stop_turn(key, &remote.turn)?;
        let mut record = self.kept.record.clone();
        record.remote_turning = None;
        self.store.save_record(&record)?;
        self.kept.record = record;
        Ok(())
    }

    fn cancel_turn(&mut self) -> io::Result<()> {
        if let Some(remote) = self.kept.record.remote_turning.clone() {
            self.stop_remote(remote)?;
        }
        if let Some(turn) = &self.turn {
            turn.cancel.cancel();
        }
        if let Some(bot) = self.turn.as_ref().map(|turn| turn.bot.clone()) {
            self.turn_ended(&bot);
        }
        self.kept.record.turning = None;
        self.state.speaking = None;
        self.state.busy = false;
        self.state.activity.clear();
        Ok(())
    }

    fn quiesce(&mut self) -> io::Result<()> {
        self.stop()?;
        self.turn.take();
        for (_, (_, cancel)) in std::mem::take(&mut self.working) {
            cancel.cancel();
        }
        self.state.stopped.clear();
        Ok(())
    }

    fn stop(&mut self) -> io::Result<()> {
        self.cancel_turn()?;
        self.discussion = None;
        self.meeting_start = None;
        self.state.paused = false;
        self.state.discussing = false;
        self.kept.record.paused = false;
        self.kept.record.talking = false;
        self.kept.record.pending_handout = None;
        self.save()?;
        self.publish();
        Ok(())
    }

    fn next(&mut self) -> io::Result<()> {
        if self.turn.is_some() {
            return Ok(());
        }
        let bots: Vec<_> = self
            .members()
            .into_iter()
            .map(|bot| (bot.id, bot.name))
            .collect();
        let Some(discussion) = &mut self.discussion else {
            return self.commit_handout();
        };
        match discussion.next(&self.kept.record.group, &self.kept.messages, &bots) {
            Next::Turn { bot, guest_of } => {
                self.launch(bot, guest_of.is_some(), false, guest_of)?
            }
            Next::WrapUp { lead } => self.launch(lead, false, true, None)?,
            next => {
                self.discussion = None;
                if next == Next::End {
                    self.commit_handout()?;
                } else {
                    self.kept.record.pending_handout = None;
                }
                self.state.discussing = false;
                self.state.paused = next == Next::Paused;
                self.kept.record.paused = self.state.paused;
                self.kept.record.talking = false;
                self.save()?;
                if let Some(meeting) = self.meeting_start.take()
                    && let Some(notices) = &self.notices
                {
                    let last = self
                        .kept
                        .messages
                        .iter()
                        .position(|message| message.id == meeting)
                        .and_then(|at| {
                            self.kept.messages[at + 1..].iter().rev().find(|message| {
                                message.author.is_some() && message.kind != Kind::Note
                            })
                        });
                    let who = last
                        .and_then(|message| message.author.as_deref())
                        .map(|id| self.name(Some(id)));
                    notices.tell(super::news::met(
                        &self.kept.record.group,
                        last,
                        who.as_deref(),
                    ));
                }
                self.publish();
            }
        }
        Ok(())
    }

    /// The chat as a bot is told it: its name, purpose and who's in it, the lead first.
    fn context(&self) -> super::peer::Context {
        let group = &self.kept.record.group;
        super::peer::Context {
            id: group.id.clone(),
            name: group.name.clone(),
            purpose: group.purpose.clone(),
            members: self.participants(),
            lead: group.members.first().cloned(),
        }
    }

    /// What `bot` is told for its turn, ending with its turn, and what the card in its own
    /// conversation shows. A bot whose own conversation hasn't heard this chat yet (or heard it
    /// only in a seat from before) is told all of it that fits. A guest answers whoever wrote
    /// message `guest_of`, or the latest message's author.
    fn turn_words(
        &self,
        bot: &str,
        guest: bool,
        wrap_up: bool,
        guest_of: Option<&str>,
    ) -> (String, String) {
        let group = &self.kept.record.group;
        let all = &self.kept.messages;
        let asker = guest_of.and_then(|id| {
            all.iter()
                .find(|message| message.id == id)
                .and_then(|message| message.author.as_deref())
        });
        let names: std::collections::HashMap<_, _> = self
            .members()
            .into_iter()
            .map(|member| (member.id, member.name))
            .collect();
        let name = |author: Option<&str>| {
            author.map_or_else(
                || "User".into(),
                |id| {
                    names
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| "A bot that left".into())
                },
            )
        };
        let heard = group
            .heard
            .get(bot)
            .filter(|_| !group.seats.contains_key(bot))
            .and_then(|id| all.iter().position(|message| &message.id == id))
            .map(|at| at + 1);
        // (What it said itself is in its own conversation already: never told or shown again.)
        let others: Vec<&Message> = all[heard.unwrap_or(0)..]
            .iter()
            .filter(|message| message.author.as_deref() != Some(bot))
            .collect();
        let text = if guest {
            let asker = asker.or_else(|| {
                all.iter()
                    .rev()
                    .find(|message| message.kind != Kind::Note)
                    .and_then(|message| message.author.as_deref())
            });
            rules::guest_text(bot, group, all, asker, &name, rules::TOLD_BUDGET)
        } else if let Some(start) = heard {
            rules::turn_text(
                bot,
                group,
                &others,
                wrap_up,
                &name,
                rules::named_blocks(&all[start..]).as_deref(),
                Some(rules::TOLD_BUDGET),
            )
        } else {
            rules::start_text(
                bot,
                group,
                all,
                wrap_up,
                &name,
                rules::named_blocks(all).as_deref(),
                rules::TOLD_BUDGET,
            )
        };
        (text, rules::card(&others, &name))
    }

    /// The seat `bot` had in this chat from before bots spoke in their own conversations,
    /// retired where it lives.
    // COMPAT(2027-03-11): Retire the previous seat conversation on its bot’s next group turn. Goes when supported upgrades, restores and rollbacks no longer need the old records.
    fn retire_old_seat(&mut self, bot: &str) -> io::Result<()> {
        let mut record = self.kept.record.clone();
        let group = &mut record.group;
        let Some(seat) = group.seats.remove(bot) else {
            return Ok(());
        };
        let key = group
            .seat_boxes
            .as_mut()
            .and_then(|boxes| boxes.remove(bot));
        if let Some(seats) = &mut group.agent_seats {
            seats.retain(|id| id != &seat);
        }
        self.store.save_record(&record)?;
        self.kept.record = record;
        self.retire_seat(bot.to_owned(), seat, key);
        Ok(())
    }

    fn launch(
        &mut self,
        bot: String,
        guest: bool,
        wrap_up: bool,
        guest_of: Option<String>,
    ) -> io::Result<()> {
        let here = crate::bots::here::BotHere::read(&self.home.join("bots"), &bot);
        if here.is_none()
            && let Some(network) = self.network.clone()
            && let Some(peer) = network.bot(&bot)
        {
            if !peer.own_turns {
                if let Ok(note) = Self::new_message(
                    format!(
                        "{} is on {}, which needs an update to take part.",
                        peer.name, peer.computer
                    ),
                    Kind::Note,
                    None,
                    None,
                ) {
                    self.append(note)?;
                }
                if let Some(discussion) = &mut self.discussion {
                    discussion.answered(Outcome::Absent, None);
                }
                return self.next();
            }
            return self.launch_remote(peer, guest, wrap_up, guest_of, network);
        }
        let Some(commands) = self.commands.upgrade() else {
            return Ok(());
        };
        self.generation += 1;
        let generation = self.generation;
        let cancel = CancellationToken::new();
        let (said, card) =
            self.turn_words(&bot, guest, wrap_up, guest_of.as_deref());
        let context = self.context();
        let told = Told {
            from: context.name.clone(),
            text: rules::told(&bot, &context, &said),
            card: Some(card),
            group: Some(self.kept.record.group.id.clone()),
            handout_members: (!guest && context.is_lead(&bot))
                .then(|| context.members.into_iter().map(|member| member.name).collect()),
        };
        let scratch = guest;
        if !scratch {
            self.retire_old_seat(&bot)?;
        }
        let prompt = self.voices.message_id();
        if !scratch
            && let (Ok(prompt), Some(here)) = (&prompt, &here)
        {
            self.kept.record.turning = Some(Turning {
                bot: bot.clone(),
                session: here.session.clone(),
                agents: true,
                prompt: prompt.clone(),
                sent: kuvo_store::now_ms_u64(),
                wrap_up: wrap_up.then_some(true),
                round_message: self.round_message(),
            });
            self.save()?;
        }
        let heard = (!scratch)
            .then(|| self.kept.messages.last().map(|message| message.id.clone()))
            .flatten();
        self.turn = Some(Turn {
            generation,
            bot: bot.clone(),
            guest,
            wrap_up,
            round: self.epoch,
            cancel: cancel.clone(),
            heard,
            remote: None,
        });
        self.state.speaking = Some(bot.clone());
        self.state.busy = false;
        self.publish();
        let voices = self.voices.clone();
        tokio::spawn(async move {
            let result = async {
                let prompt = prompt?;
                if cancel.is_cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                voices.tell(&bot, &prompt, told).await?;
                let events = commands.clone();
                let watch = Watch::new(move |progress| {
                    let _ = events.try_send(Command::Progress {
                        generation,
                        progress,
                    });
                })
                .with_activity();
                voices.follow(&bot, &prompt, &cancel, Some(watch)).await
            }
            .await;
            let _ = commands
                .send(Command::Finished { generation, result })
                .await;
        });
        Ok(())
    }

    fn launch_remote(
        &mut self,
        peer: super::peer::PeerBot,
        guest: bool,
        wrap_up: bool,
        guest_of: Option<String>,
        network: super::peer::Network,
    ) -> io::Result<()> {
        use super::peer::{Kind as TurnKind, Turn as PeerTurn};
        let id = super::peer::turn_id()?;
        let (text, card) =
            self.turn_words(&peer.id, guest, wrap_up, guest_of.as_deref());
        let kind = if guest {
            TurnKind::Guest
        } else if wrap_up {
            TurnKind::WrapUp
        } else {
            TurnKind::Turn
        };
        if !guest {
            self.retire_old_seat(&peer.id)?;
        }
        let heard = self.kept.messages.last().map(|message| message.id.clone());
        let durable = network.durable_turns(peer.key);
        let turn = PeerTurn {
            id: id.clone(),
            chat: self.context(),
            bot: peer.id.clone(),
            kind,
            text,
            card: Some(card),
            recoverable: durable,
        };
        let pending = RemoteTurning {
            peer: kuvo_wire::keys::encode(&peer.key),
            turn,
            heard,
            split: None,
            round_message: self.round_message(),
            sent: kuvo_store::now_ms(),
            stopping: false,
            settlement: None,
        };
        let mut record = self.kept.record.clone();
        record.remote_turning = Some(pending.clone());
        self.store.save_record(&record)?;
        self.kept.record = record;
        self.follow_remote(network, pending, false)
    }

    fn follow_remote(&mut self, network: super::peer::Network, pending: RemoteTurning, recovering: bool) -> io::Result<()> {
        use super::peer::Kind as TurnKind;
        let Some(commands) = self.commands.upgrade() else { return Ok(()) };
        let key = kuvo_wire::keys::decode_exact::<32>(&pending.peer)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "The saved group peer is not a computer key."))?;
        let turn = pending.turn;
        if turn.chat.id != self.kept.record.group.id {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The saved peer turn belongs to another group."));
        }
        self.generation += 1;
        let generation = self.generation;
        let cancel = CancellationToken::new();
        self.turn = Some(Turn {
            generation,
            bot: turn.bot.clone(),
            guest: turn.kind == TurnKind::Guest,
            wrap_up: turn.kind == TurnKind::WrapUp,
            round: self.epoch,
            cancel: cancel.clone(),
            heard: pending.heard,
            remote: Some((key, turn.id.clone())),
        });
        self.state.speaking = Some(turn.bot.clone());
        self.state.busy = false;
        self.publish();
        tokio::spawn(async move {
            let events = commands.clone();
            let result = network
                .turn(key, turn, pending.sent, recovering, &cancel, move |state| {
                    let _ = events.try_send(Command::RemoteState { generation, state });
                })
                .await;
            let _ = commands
                .send(Command::RemoteFinished { generation, result })
                .await;
        });
        Ok(())
    }

    fn remote_state(&mut self, generation: u64, state: super::peer::State) -> io::Result<()> {
        use super::peer::State as PeerState;
        let Some(turn) = self
            .turn
            .as_ref()
            .filter(|turn| turn.generation == generation && !turn.cancel.is_cancelled())
        else {
            return Ok(());
        };
        if turn.remote.is_none() {
            return Ok(());
        }
        match state {
            PeerState::Started => self.started(generation),
            PeerState::Busy { busy } => self.progress(generation, Progress::Busy(busy)),
            PeerState::Stopped { stopped } => {
                self.progress(generation, Progress::Stopped(stopped))
            }
            PeerState::Activity { by_kind: true, activity } => {
                self.progress(generation, Progress::Activity(activity))
            }
            _ => Ok(()),
        }
    }

    async fn remote_finished(&mut self, generation: u64, result: io::Result<super::peer::Answer>) -> io::Result<()> {
        if result.as_ref().is_ok_and(|answer| answer.ok) {
            self.remote_state(generation, super::peer::State::Started)?;
        }
        self.finished(generation, result.and_then(super::peer::Answer::said))
            .await
    }

    /// How the turn under way is going, as its bot's conversation says.
    fn progress(&mut self, generation: u64, progress: Progress) -> io::Result<()> {
        if !self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.generation == generation && !turn.cancel.is_cancelled())
        {
            return Ok(());
        }
        match progress {
            Progress::Busy(busy) => {
                if !busy {
                    self.started(generation)?;
                }
                if busy != self.state.busy {
                    self.state.busy = busy;
                    self.publish_activity();
                }
            }
            Progress::Stopped(stopped) => {
                let Some(bot) = self.turn.as_ref().map(|turn| turn.bot.clone()) else {
                    return Ok(());
                };
                self.state.stopped.retain(|id| id != &bot);
                if stopped {
                    self.state.stopped.push(bot);
                }
                self.publish();
            }
            Progress::Activity(shown) => {
                self.state.activity = shown;
                self.state.heard = Some(tokio::time::Instant::now());
                self.publish_activity();
            }
        }
        Ok(())
    }

    /// The bot speaking has the chat's message now: what it was told is what it has heard.
    fn started(&mut self, generation: u64) -> io::Result<()> {
        let Some(turn) = self
            .turn
            .as_mut()
            .filter(|turn| turn.generation == generation && !turn.cancel.is_cancelled())
        else {
            return Ok(());
        };

        if !turn.guest {
            if let Some(heard) = turn.heard.take() {
                let previous = self
                    .kept
                    .record
                    .group
                    .heard
                    .get(&turn.bot)
                    .and_then(|id| self.kept.messages.iter().position(|m| &m.id == id));
                let current = self.kept.messages.iter().position(|m| m.id == heard);
                if current.is_some() && current >= previous {
                    self.kept.record.group.heard.insert(turn.bot.clone(), heard);
                }
            }
            if let Some(retracted) = &mut self.kept.record.group.retracted {
                retracted.remove(&turn.bot);
            }
            self.save()?;
        }
        self.publish();
        Ok(())
    }

    async fn finished(&mut self, generation: u64, result: io::Result<rules::Said>) -> io::Result<()> {
        if !self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.generation == generation)
        {
            return Ok(());
        }
        // (An answer came: the bot had the chat's lines, though word of it was missed.)
        if result.is_ok() {
            self.started(generation)?;
        }
        let Some(turn) = self.turn.take() else {
            return Ok(());
        };
        if turn.cancel.is_cancelled() {
            self.save()?;
            self.publish();
            return self.next();
        }
        let prompt = self.kept.record.turning.as_ref()
            .filter(|turning| turning.bot == turn.bot)
            .map(|turning| turning.prompt.clone())
            .or_else(|| turn.remote.as_ref().map(|(_, id)| id.clone()));
        let round = self.kept.record.turning.as_ref().and_then(|turning| turning.round_message.as_ref())
            .or_else(|| self.kept.record.remote_turning.as_ref().and_then(|turning| turning.round_message.as_ref()));
        if !turn.guest && turn.round == self.epoch
            && round == self.round_message().as_ref()
            && self.context().is_lead(&turn.bot)
            && let (Ok(answer), Some(prompt)) = (&result, prompt.as_deref())
            && !answer.passed
            && let Some(handout) = &answer.handout
        {
            self.keep_handout(&turn.bot, prompt, handout)?;
        }
        let turn_prompt = self.kept.record.turning.take()
            .filter(|turning| turning.bot == turn.bot)
            .map(|turning| turning.prompt)
            .or_else(|| turn.remote.as_ref().map(|(_, id)| id.clone()));
        let remote = self.kept.record.remote_turning.take();
        self.state.speaking = None;
        self.state.busy = false;
        self.state.activity.clear();
        self.turn_ended(&turn.bot);
        let mut outcome = Outcome::Silent;
        let mut posted = None;
        match result {
            Ok(answer) if answer.passed => outcome = Outcome::Passed,
            Ok(answer) if answer.text.is_empty() && answer.error.is_some() => {
                outcome = Outcome::Absent;
                if let Ok(mut message) = Self::new_message(
                    format!(
                        "{} couldn’t answer: {}",
                        self.name(Some(&turn.bot)),
                        answer.error.unwrap_or_default()
                    ),
                    Kind::Note,
                    None,
                    None,
                ) {
                    if let Some(prompt) = &turn_prompt {
                        message.other.insert("turnPrompt".into(), json!(prompt));
                    }
                    self.append(message)?;
                }
            }
            Ok(answer) if !answer.text.is_empty() => {
                outcome = Outcome::Said;
                if let Ok(mut message) = Self::new_message(
                    answer.text,
                    if turn.wrap_up {
                        Kind::WrapUp
                    } else {
                        Kind::Message
                    },
                    Some(turn.bot.clone()),
                    None,
                ) {
                    message.steps = (!answer.steps.is_empty()).then_some(answer.steps);
                    if let Some(prompt) = &turn_prompt {
                        message.other.insert("turnPrompt".into(), json!(prompt));
                    }
                    self.append(message.clone())?;
                    self.mark_posted(&turn, answer.rows);
                    posted = Some(message);
                }
            }
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
            Err(error) => {
                outcome = Outcome::Absent;
                if let Ok(mut message) = Self::new_message(
                    format!("{} couldn’t answer: {error}", self.name(Some(&turn.bot))),
                    Kind::Note,
                    None,
                    None,
                ) {
                    if let Some(prompt) = &turn_prompt {
                        message.other.insert("turnPrompt".into(), json!(prompt));
                    }
                    self.append(message)?;
                }
            }
        }
        if let Some(discussion) = &mut self.discussion {
            discussion.answered(outcome, posted.as_ref());
        }
        if let Some(remote) = remote {
            self.settle_remote(remote, posted.is_some())?;
        } else {
            self.save()?;
        }
        self.publish();
        self.next()
    }

    /// A saved turn names the user message (or meeting) that opened its round. A newer message
    /// supersedes an unfinished hand-out, including if the owner restarts in between.
    fn round_message(&self) -> Option<String> {
        self.kept.messages.iter().rev()
            .find(|message| message.author.is_none() && matches!(message.kind, Kind::Message | Kind::Meeting))
            .map(|message| message.id.clone())
    }

    /// Keep the lead's latest decision in this round before retiring its turn. Work is not
    /// delivered while other bots still have the floor.
    fn keep_handout(&mut self, lead: &str, prompt: &str, handout: &rules::Handout) -> io::Result<()> {
        use super::store::{PendingHandout, Task, TaskState};
        if self.kept.record.pending_handout.as_ref().is_some_and(|pending| pending.prompt == prompt) {
            return Ok(());
        }
        let bots: Vec<_> = self.members().into_iter()
            .filter(|bot| self.kept.record.group.members.contains(&bot.id)).collect();
        let names: Vec<_> = bots.iter().map(|bot| bot.name.clone()).collect();
        if !handout.validate(&names) {
            return Ok(());
        }
        let mut tasks = Vec::new();
        for part in &handout.parts {
            let Some(bot) = bots.iter().find(|bot| bot.name == part.name) else { continue };
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
            let after: Vec<_> = part.after.iter().filter_map(|name| {
                bots.iter().find(|bot| &bot.name == name).map(|bot| bot.id.clone())
            }).collect();
            tasks.push(Task {
                id: format!("gt_{}", hex::encode(bytes)),
                bot: bot.id.clone(),
                task: part.task.trim().to_owned(),
                source: None,
                state: if handout.go { TaskState::Waiting } else { TaskState::Proposed },
                prompt: None,
                started: None,
                finished: None,
                after: (!after.is_empty()).then_some(after),
                lost: None,
            });
        }
        self.kept.record.pending_handout = Some(PendingHandout {
            prompt: prompt.into(), round_message: self.round_message(), lead: lead.into(), tasks,
        });
        self.save()
    }

    // The lead can request work, never vouch for the user's consent. Only the
    // recipient's computer knows its grants. Ask the user for a remote split.
    fn accepts_work(&self, recipient: &str, lead: &str) -> bool {
        if self.network.as_ref().is_some_and(|network| network.bot(recipient).is_some()) {
            return false;
        }
        let bots = self.home.join("bots");
        crate::bots::here::BotHere::read(&bots, recipient).is_some_and(|bot| {
            !bot.moving() && kuvo_engine::work_source(&bots, recipient, &bot.session, lead)
        })
    }

    /// Put the agreed work on the round's last message. Persist stable task IDs before starting
    /// anything; a replay after the transcript was saved only retires the pending hand-out.
    fn commit_handout(&mut self) -> io::Result<()> {
        if !self.kept.record.visible() || self.kept.record.restore_review {
            return Ok(());
        }
        let Some(mut pending) = self.kept.record.pending_handout.clone() else { return Ok(()) };
        let mut anchor = self.kept.messages.iter().find(|message|
            message.other.get("handoutTurn").and_then(Value::as_str) == Some(pending.prompt.as_str())
        ).map(|message| message.id.clone());
        if anchor.is_none() && !pending.tasks.is_empty()
            && pending.round_message == self.round_message()
            && self.context().is_lead(&pending.lead)
            && pending.tasks.iter().all(|part| self.kept.record.group.members.contains(&part.bot))
        {
            // The task card belongs to a bot's message. If the lead only used tools and no bot
            // spoke, keep a message with just the tasks in the group, not in its conversation.
            // Check the entire split before starting any part, including on replay.
            let allowed = pending.tasks.iter().all(|task| {
                task.state == super::store::TaskState::Waiting && self.accepts_work(&task.bot, &pending.lead)
            });
            for task in &mut pending.tasks {
                if allowed {
                    task.source = Some(WorkSource::Lead(pending.lead.clone()));
                    task.started = Some(stamp());
                } else {
                    task.state = super::store::TaskState::Proposed;
                    task.source = None;
                    task.started = None;
                }
            }
            let after = pending.round_message.as_ref()
                .and_then(|id| self.kept.messages.iter().position(|message| &message.id == id))
                .map_or(0, |at| at + 1);
            let last = self.kept.messages[after..].iter_mut().rev()
                .find(|message| message.author.is_some() && message.kind != Kind::Note && message.report.is_none());
            if let Some(message) = last.filter(|message| message.tasks.is_none()) {
                message.tasks = Some(pending.tasks);
                message.other.insert("handoutTurn".into(), json!(pending.prompt));
                anchor = Some(message.id.clone());
                self.store.save_messages(&self.kept.record.group.id, &self.kept.messages)?;
            } else {
                let mut message = Self::new_message(String::new(), Kind::Message, Some(pending.lead), None)?;
                message.tasks = Some(pending.tasks);
                message.other.insert("handoutTurn".into(), json!(pending.prompt));
                anchor = Some(message.id.clone());
                self.append(message)?;
            }
        }
        self.kept.record.pending_handout = None;
        self.save()?;
        if let Some(anchor) = anchor {
            self.start_ready(&anchor)?;
        }
        Ok(())
    }

    fn settle_remote(&mut self, mut remote: RemoteTurning, posted: bool) -> io::Result<()> {
        let network = self.network.as_ref()
            .ok_or_else(|| io::Error::other("The group peer connection is unavailable."))?;
        let key = kuvo_wire::keys::decode_exact::<32>(&remote.peer)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "The saved group peer is not a computer key."))?;
        if remote.settlement.is_none() {
            remote.settlement = Some(if posted {
                RemoteSettlement::Posted(Posted {
                    group: self.kept.record.group.id.clone(),
                    title: self.kept.record.group.name.clone(),
                })
            } else {
                RemoteSettlement::Finished
            });
            // Even a turn with no transcript row has a terminal disposition
            // before the peer is allowed to retire its result.
            let mut record = self.kept.record.clone();
            record.remote_turning = Some(remote.clone());
            self.store.save_record(&record)?;
            self.kept.record = record;
        }
        let posted = match remote.settlement {
            Some(RemoteSettlement::Posted(posted)) => Some(posted),
            _ => None,
        };
        if remote.turn.recoverable {
            network.settled(key, remote.turn.id, posted)?;
        } else if let Some(posted) = posted {
            network.posted(key, remote.turn.id, posted);
        }
        let mut record = self.kept.record.clone();
        record.remote_turning = None;
        self.store.save_record(&record)?;
        self.kept.record = record;
        Ok(())
    }

    /// The answer `turn` posted, marked so in its bot's own conversation: here, or by word to the
    /// bot's computer, which knows the rows it's from.
    fn mark_posted(&self, turn: &Turn, rows: Vec<String>) {
        let posted = Posted {
            group: self.kept.record.group.id.clone(),
            title: self.kept.record.group.name.clone(),
        };
        if turn.remote.is_some() {
            // The durable settlement below includes Posted for remote turns.
            return;
        }
        let (voices, bot) = (self.voices.clone(), turn.bot.clone());
        tokio::spawn(async move {
            if let Err(error) = voices.posted(&bot, &rows, posted).await {
                eprintln!("Kuvo could not mark a group answer as posted: {error}");
            }
        });
    }

    /// A turn's mark that its bot's conversation is stopped goes with it, unless the bot's work
    /// here waits on that conversation too (its own follow keeps the mark).
    fn turn_ended(&mut self, bot: &str) {
        let working = self.kept.messages.iter().any(|message| {
            message.tasks.iter().flatten().any(|task| {
                task.bot == bot && task.state == super::store::TaskState::Working
            })
        });
        if !working {
            self.state.stopped.retain(|id| id != bot);
        }
    }

    fn task(&self, wrap_up: &str, id: &str) -> Option<&super::store::Task> {
        self.kept
            .messages
            .iter()
            .find(|m| m.id == wrap_up)?
            .tasks
            .as_ref()?
            .iter()
            .find(|task| task.id == id)
    }
    fn task_mut(&mut self, wrap_up: &str, id: &str) -> Option<&mut super::store::Task> {
        self.kept
            .messages
            .iter_mut()
            .find(|m| m.id == wrap_up)?
            .tasks
            .as_mut()?
            .iter_mut()
            .find(|task| task.id == id)
    }
    fn start_work(&mut self, wrap_up: &str) -> io::Result<()> {
        use super::store::TaskState::*;
        let Some(tasks) = self
            .kept
            .messages
            .iter_mut()
            .find(|m| m.id == wrap_up)
            .and_then(|m| m.tasks.as_mut())
        else {
            return Ok(());
        };
        let mut started = false;
        for task in tasks.iter_mut().filter(|task| task.state == Proposed) {
            task.source = Some(WorkSource::User);
            task.state = Waiting;
            task.started = Some(stamp());
            started = true;
        }
        self.store
            .save_messages(&self.kept.record.group.id, &self.kept.messages)?;
        // (The split is a card where it was made: further up by now, the chat's end says so.)
        if started && self.kept.messages.last().is_some_and(|last| last.id != wrap_up) {
            self.append(Self::new_message("You started the work as it was split.".into(), Kind::Note, None, None)?)?;
        }
        self.start_ready(wrap_up)
    }
    fn start_ready(&mut self, wrap_up: &str) -> io::Result<()> {
        use super::store::TaskState::*;
        loop {
            let Some(tasks) = self
                .kept
                .messages
                .iter()
                .find(|message| message.id == wrap_up)
                .and_then(|m| m.tasks.as_ref())
            else {
                return Ok(());
            };
            let mut change = None;
            for task in tasks.iter().filter(|task| task.state == Waiting) {
                let first = tasks
                    .iter()
                    .filter(|other| {
                        other.id != task.id
                            && task
                                .after
                                .as_ref()
                                .is_some_and(|after| after.contains(&other.bot))
                    })
                    .collect::<Vec<_>>();
                if first.iter().any(|other| other.state == Failed) {
                    change = Some((vec![task.id.clone()], Failed));
                    break;
                }
                if first.iter().all(|other| other.state == Done) {
                    change = Some((vec![task.id.clone()], Working));
                    break;
                }
                if let Some(ring) = rules::ring(task, tasks) {
                    change = Some((ring.iter().map(|task| task.id.clone()).collect(), Failed));
                    break;
                }
            }
            let Some((ids, state)) = change else {
                break;
            };
            for id in &ids {
                if let Some(task) = self.task_mut(wrap_up, id) {
                    task.state = state;
                    if state == Failed {
                        task.finished = Some(stamp());
                    }
                }
            }
            self.store
                .save_messages(&self.kept.record.group.id, &self.kept.messages)?;
            if state == Working {
                for id in ids {
                    self.hand_work(wrap_up, &id)?;
                }
            }
        }
        self.publish();
        Ok(())
    }
    fn hand_work(&mut self, wrap_up: &str, id: &str) -> io::Result<()> {
        if self.working.contains_key(id) {
            return Ok(());
        }
        let Some(task) = self.task(wrap_up, id).cloned() else {
            return Ok(());
        };
        let Some(message) = self.kept.messages.iter().find(|m| m.id == wrap_up) else {
            return Ok(());
        };
        let user_started = task.source == Some(WorkSource::User);
        // A dependency may finish long after the split was made. Recheck at
        // dispatch, but keep following a prompt that was already delivered.
        if task.prompt.is_none() && !user_started
            && !matches!(&task.source, Some(WorkSource::Lead(lead)) if self.accepts_work(&task.bot, lead))
        {
            if let Some(task) = self.task_mut(wrap_up, id) {
                task.state = super::store::TaskState::Proposed;
                task.source = None;
                task.started = None;
            }
            self.store.save_messages(&self.kept.record.group.id, &self.kept.messages)?;
            return Ok(());
        }
        let before = message
            .tasks
            .as_ref()
            .into_iter()
            .flatten()
            .filter(|other| {
                task.after
                    .as_ref()
                    .is_some_and(|after| after.contains(&other.bot))
            })
            .filter_map(|other| {
                let report = self
                    .kept
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.report.as_deref() == Some(&other.id))?;
                Some((self.name(Some(&other.bot)), report.text.clone()))
            })
            .collect::<Vec<_>>();
        let from = format!(
            "{}'s {}",
            self.name(message.author.as_deref()),
            if message.kind == Kind::WrapUp {
                "wrap-up"
            } else {
                "last message"
            }
        );
        let text = rules::compose(
            &task.task,
            &self.kept.record.group,
            &message.text,
            &from,
            &before,
            user_started,
        );
        let former_peer = task.prompt.as_deref().and_then(|prompt| prompt.strip_prefix("peer:"))
            .and_then(kuvo_wire::keys::decode_exact::<32>);
        if let Some(network) = self.network.clone()
            && let Some((key, peer)) = former_peer.map(|key| (key, None))
                .or_else(|| network.bot(&task.bot).map(|peer| (peer.key, Some(peer))))
        {
            if let Some(peer) = peer.filter(|peer| !peer.takes_groups) {
                return Err(io::Error::other(format!(
                    "{} needs an update to take part",
                    peer.computer
                )));
            }
            if former_peer.is_none() {
                if let Some(part) = self.task_mut(wrap_up, id) {
                    part.prompt = Some(format!("peer:{}", kuvo_wire::keys::encode(&key)));
                }
            }
            // A visible assignment may have survived an earlier failed barrier.
            self.store.save_messages(&self.kept.record.group.id, &self.kept.messages)?;
            let Some(commands) = self.commands.upgrade() else {
                return Ok(());
            };
            let cancel = CancellationToken::new();
            self.generation += 1;
            let ticket = self.generation;
            self.working.insert(id.to_owned(), (ticket, cancel.clone()));
            let given = super::peer::WorkGiven {
                user_started,
                task: id.into(),
                wrap_up: wrap_up.into(),
                chat: self.kept.record.group.id.clone(),
                bot: task.bot.clone(),
                text,
                started: task
                    .started
                    // The task start is a full timestamp string.
                    .unwrap_or_else(|| jiff::Timestamp::now().to_string()),
                name: Some(self.kept.record.group.name.clone()),
            };
            tokio::spawn(async move {
                let events = commands.clone();
                let bot = given.bot.clone();
                let wrap_up = given.wrap_up.clone();
                let task = given.task.clone();
                let held_task = task.clone();
                let result = network
                    .work(key, given, &cancel, move |stopped| {
                        let _ = events.try_send(Command::Held {
                            task: held_task.clone(),
                            ticket,
                            bot: bot.clone(),
                            stopped,
                        });
                    })
                    .await;
                let _ = commands
                    .send(Command::Report {
                        wrap_up,
                        task,
                        ticket,
                        result,
                    })
                    .await;
            });
            return Ok(());
        }
        let (prompt, send) = match task.prompt {
            Some(prompt) => (prompt, false),
            None => (self.voices.message_id()?, true),
        };
        if send {
            if let Some(task) = self.task_mut(wrap_up, id) {
                task.prompt = Some(prompt.clone());
            }
            self.store
                .save_messages(&self.kept.record.group.id, &self.kept.messages)?;
        }
        let Some(commands) = self.commands.upgrade() else {
            return Ok(());
        };
        let cancel = CancellationToken::new();
        self.generation += 1;
        let ticket = self.generation;
        self.working.insert(id.to_owned(), (ticket, cancel.clone()));
        let (voices, wrap_up, id, group, chat) = (
            self.voices.clone(),
            wrap_up.to_owned(),
            id.to_owned(),
            self.kept.record.group.name.clone(),
            self.kept.record.group.id.clone(),
        );
        tokio::spawn(async move {
            let result = async {
                if send {
                    let told = Told {
                        from: group,
                        text,
                        card: None,
                        // (Its part is the group's work: what it asks you doing it shows in the group.)
                        group: Some(chat),
                        handout_members: None,
                    };
                    voices.tell(&task.bot, &prompt, told).await?;
                }
                let bot = task.bot.clone();
                let events = commands.clone();
                let held_task = id.clone();
                let held = Watch::new(move |progress| {
                    if let Progress::Stopped(stopped) = progress {
                        let _ = events.try_send(Command::Held {
                            task: held_task.clone(),
                            ticket,
                            bot: bot.clone(),
                            stopped,
                        });
                    }
                });
                voices
                    .follow(&task.bot, &prompt, &cancel, Some(held))
                    .await
            }
            .await;
            let _ = commands
                .send(Command::Report {
                    wrap_up,
                    task: id,
                    ticket,
                    result,
                })
                .await;
        });
        Ok(())
    }
    fn resume_work(&mut self) -> io::Result<()> {
        if self.kept.record.status != Status::Active || self.kept.record.restore_review {
            return Ok(());
        }
        let wraps = self
            .kept
            .messages
            .iter()
            .filter(|message| message.tasks.is_some())
            .map(|message| message.id.clone())
            .collect::<Vec<_>>();
        for wrap in wraps {
            let ids = self
                .kept
                .messages
                .iter()
                .find(|m| m.id == wrap)
                .and_then(|m| m.tasks.as_ref())
                .into_iter()
                .flatten()
                .filter(|task| task.state == super::store::TaskState::Working)
                .map(|task| task.id.clone())
                .collect::<Vec<_>>();
            for id in ids {
                self.hand_work(&wrap, &id)?;
            }
            self.start_ready(&wrap)?;
        }
        Ok(())
    }
    fn cancel_missing_work(&mut self) {
        let wanted: std::collections::HashSet<_> = self
            .kept
            .messages
            .iter()
            .flat_map(|m| m.tasks.iter().flatten().map(|task| task.id.clone()))
            .collect();
        self.working.retain(|id, (_, cancel)| {
            if wanted.contains(id) {
                true
            } else {
                cancel.cancel();
                false
            }
        });
    }
    fn report(&mut self, wrap_up: &str, id: &str, result: io::Result<rules::Said>) -> io::Result<()> {
        use super::store::TaskState::*;
        if result.as_ref().err().and_then(|error| error.get_ref()).is_some_and(|error| error.is::<super::peer::ReportStorageError>()) {
            return result.map(|_| ());
        }
        self.working.remove(id);
        let Some(task) = self
            .task_mut(wrap_up, id)
            .filter(|task| task.state == Working)
        else {
            return Ok(());
        };
        let peer = task.prompt.as_deref().and_then(|prompt| prompt.strip_prefix("peer:"))
            .and_then(kuvo_wire::keys::decode_exact::<32>);
        task.finished = Some(stamp());
        let bot = task.bot.clone();
        match result {
            Ok(answer) => {
                task.state = Done;
                if !answer.passed && !answer.text.is_empty() {
                    let mut message = Self::new_message(answer.text, Kind::Message, Some(bot), None)?;
                    message.report = Some(id.into());
                    let notice = self.notices.as_ref().map(|notices| {
                        (
                            notices.clone(),
                            super::news::done(
                                &self.kept.record.group,
                                &self.name(message.author.as_deref()),
                                &message.text,
                            ),
                        )
                    });
                    self.append(message)?;
                    if let Some((notices, notice)) = notice
                    {
                        notices.tell(notice);
                    }
                }
            }
            Err(error) => {
                task.state = Failed;
                let message = Self::new_message(
                    format!(
                        "{} couldn’t finish its part: {error}",
                        self.name(Some(&bot))
                    ),
                    Kind::Note,
                    None,
                    None,
                )?;
                self.append(message)?;
            }
        }
        self.store
            .save_messages(&self.kept.record.group.id, &self.kept.messages)?;
        // Only the terminal transcript is authoritative now. If cleanup
        // fails, a duplicate report can still be acknowledged safely.
        if let Some((network, key)) = self.network.as_ref().zip(peer)
            && let Err(error) = network.retire_report(key, &self.kept.record.group.id, id)
        {
            eprintln!("Kuvo could not retire a committed group report: {error}");
        }
        self.start_ready(wrap_up)?;
        self.publish();
        Ok(())
    }

    /// The answer a bot was giving when Kuvo stopped, followed in its own conversation: never
    /// asked again. A seat's turn from before bots spoke in their own conversations is let go.
    fn recover(&mut self) -> io::Result<()> {
        if let Some(remote) = self.kept.record.remote_turning.clone() {
            if remote.stopping {
                return self.stop_remote(remote);
            }
            if remote.settlement.is_some() {
                return self.settle_remote(remote, false);
            }
            // A transcript write (including a persisted split with stable task IDs)
            // can precede the retirement of its peer request.
            if let Some(message) = self.kept.messages.iter().find(|message| ["turnPrompt", "splitTurn"].iter().any(|field|
                message.other.get(*field).and_then(Value::as_str) == Some(remote.turn.id.as_str())))
            {
                let posted = message.author.as_deref() == Some(remote.turn.bot.as_str())
                    && message.other.get("turnPrompt").and_then(Value::as_str) == Some(remote.turn.id.as_str());
                return self.settle_remote(remote, posted);
            }
            // COMPAT(2027-03-11): An earlier owner may have reserved a separate hand-out turn.
            // It is no longer wanted; never send it again or interpret its prose.
            if remote.split.is_some() || remote.turn.kind == super::peer::Kind::Split {
                return self.stop_remote(remote);
            }
            let network = self.network.clone().ok_or_else(|| io::Error::other("The group peer connection is unavailable."))?;
            return self.follow_remote(network, remote, true);
        }
        let Some(turning) = self.kept.record.turning.clone() else {
            return Ok(());
        };
        // The transcript may have been published just before clearing the turning
        // marker failed. Its recorded prompt proves the answer is already here.
        if self.kept.messages.iter().any(|message| message.other.get("turnPrompt").and_then(Value::as_str) == Some(turning.prompt.as_str())) {
            self.kept.record.turning = None;
            self.save()?;
            return Ok(());
        }
        let current = crate::bots::here::BotHere::read(&self.home.join("bots"), &turning.bot)
            .map(|bot| bot.session);
        if current.as_deref() != Some(turning.session.as_str()) {
            self.kept.record.turning = None;
            self.save()?;
            return Ok(());
        }
        let Some(commands) = self.commands.upgrade() else {
            return Ok(());
        };
        self.generation += 1;
        let generation = self.generation;
        let cancel = CancellationToken::new();
        self.state.speaking = Some(turning.bot.clone());
        self.turn = Some(Turn {
            generation,
            bot: turning.bot.clone(),
            guest: false,
            wrap_up: turning.wrap_up.unwrap_or(false),
            round: self.epoch,
            cancel: cancel.clone(),
            heard: None,
            remote: None,
        });
        let voices = self.voices.clone();
        let group = self.kept.record.group.id.clone();
        self.publish();
        tokio::spawn(async move {
            let _ = voices.grouped(&turning.bot, &turning.prompt, &group).await;
            let events = commands.clone();
            let watch = Watch::new(move |progress| {
                let _ = events.try_send(Command::Progress {
                    generation,
                    progress,
                });
            })
            .with_activity();
            let result = voices
                .follow(&turning.bot, &turning.prompt, &cancel, Some(watch))
                .await;
            let _ = voices.grouped(&turning.bot, &turning.prompt, &group).await;
            let _ = commands
                .send(Command::Finished { generation, result })
                .await;
        });
        Ok(())
    }

    fn next_meeting(&self) -> Option<i64> {
        if self.persistence_fault.is_some() || self.kept.record.status != Status::Active || self.kept.record.restore_review {
            return None;
        }
        self.kept
            .record
            .group
            .meeting
            .as_ref()?
            .next
            .parse::<Timestamp>()
            .ok()
            .map(|t| t.as_second())
    }

    async fn meeting(&mut self) -> io::Result<()> {
        let Some(meeting) = self.kept.record.group.meeting.clone() else {
            return Ok(());
        };
        let due = meeting
            .next
            .parse::<Timestamp>()
            .map_err(io::Error::other)?
            .as_second();
        let now = kuvo_store::now_secs();
        if let Some(zone) = self.voices.zone() {
            self.zone = zone;
        }
        if due > now {
            return Ok(());
        }
        self.kept.record.group.meeting = clock::after_meeting(&meeting, &self.zone, now);
        self.save()?;
        let message = Self::new_message(meeting.topic, Kind::Meeting, None, None)?;
        self.meeting_start = Some(message.id.clone());
        self.append(message)?;
        self.begin(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_engine::AgentCall;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Bots that answer in their own conversations: what each was told, and their answers.
    #[derive(Default)]
    struct FixtureVoices {
        ids: AtomicU64,
        told: std::sync::Mutex<Vec<(String, String, Told)>>,
        retired: std::sync::Mutex<Vec<String>>,
        hold: bool,
        busy_until: Option<Arc<tokio::sync::Notify>>,
        /// Its conversation stopped by you while the message waits.
        stopped: bool,
        lead_handout: Option<rules::Handout>,
        lead_passed: bool,
        /// Each bot ends every answer naming the other.
        naming: bool,
        posted: std::sync::Mutex<Vec<(String, Vec<String>, Posted)>>,
    }

    impl FixtureVoices {
        fn told(&self) -> Vec<(String, String, Told)> {
            self.told.lock().unwrap().clone()
        }
    }

    impl Port for FixtureVoices {
        fn remember<'a>(&'a self, _: &'a str, _: Option<String>) -> AgentCall<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn message_id(&self) -> io::Result<String> {
            Ok(format!("msg_{}", self.ids.fetch_add(1, Ordering::Relaxed)))
        }
        fn tell<'a>(&'a self, bot: &'a str, prompt: &'a str, told: Told) -> AgentCall<'a, ()> {
            Box::pin(async move {
                self.told
                    .lock()
                    .unwrap()
                    .push((bot.into(), prompt.into(), told));
                Ok(())
            })
        }
        fn follow<'a>(
            &'a self,
            bot: &'a str,
            _: &'a str,
            cancel: &'a CancellationToken,
            watch: Option<Watch>,
        ) -> AgentCall<'a, rules::Said> {
            Box::pin(async move {
                if let (Some(until), Some(watch)) = (&self.busy_until, &watch) {
                    if self.stopped {
                        watch.tell(Progress::Stopped(true));
                    }
                    watch.tell(Progress::Busy(true));
                    until.notified().await;
                    if self.stopped {
                        watch.tell(Progress::Stopped(false));
                    }
                    watch.tell(Progress::Busy(false));
                } else if let Some(watch) = &watch {
                    // (It has the message at once.)
                    watch.tell(Progress::Busy(false));
                }
                if self.hold {
                    cancel.cancelled().await;
                }
                if cancel.is_cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let text = match (bot, self.naming) {
                    ("bot_a", true) => "@Ben, can you check the firewall?",
                    (_, true) => "@Ada, it's fine. Can you check DNS?",
                    ("bot_a", false) => "We can do that.",
                    _ => "",
                };
                Ok(rules::Said {
                    text: text.into(),
                    passed: text.is_empty() || (bot == "bot_a" && self.lead_passed),
                    handout: if bot == "bot_a" { self.lead_handout.clone() } else { None },
                    rows: vec![format!("row_{bot}")],
                    ..Default::default()
                })
            })
        }
        fn retire<'a>(&'a self, seat: &'a str, _: &'a str, _: &'a str) -> AgentCall<'a, ()> {
            Box::pin(async move {
                self.retired.lock().unwrap().push(seat.into());
                Ok(())
            })
        }
        fn posted<'a>(
            &'a self,
            bot: &'a str,
            rows: &'a [String],
            posted: Posted,
        ) -> AgentCall<'a, ()> {
            Box::pin(async move {
                self.posted
                    .lock()
                    .unwrap()
                    .push((bot.into(), rows.to_vec(), posted));
                Ok(())
            })
        }
    }

    fn kept_fixture(home: &std::path::Path) -> Kept {
        for (id, name) in [("bot_a", "Ada"), ("bot_b", "Ben")] {
            let folder = home.join("bots").join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("bot.json"),
                serde_json::to_vec(&json!({"kuvo":1,"id":id,"name":name})).unwrap(),
            )
            .unwrap();
            std::fs::write(folder.join("session"), format!("ses_own_{id}")).unwrap();
        }
        changes::make(
            &json!({"name":"Plan","members":["bot_a","bot_b"]}),
            &view::local_members(home),
            &TimeZone::UTC,
            kuvo_store::now_secs(),
        )
        .unwrap()
    }

    async fn settled(chat: &Chat, done: impl Fn(&Snapshot) -> bool) {
        let mut changes = chat.changes();
        let waited = tokio::time::timeout(
            Duration::from_secs(5),
            changes.wait_for(|snapshot| done(snapshot)),
        )
        .await;
        if waited.is_err() {
            let snapshot = chat.snapshot();
            panic!(
                "never settled: {:?} {:?} {:?}",
                snapshot.state,
                snapshot.kept.record,
                snapshot.kept.messages.iter().map(|message| &message.text).collect::<Vec<_>>()
            );
        }
    }

    #[tokio::test]
    async fn bot_page_unlisted_group_lead_needs_user_approval_before_starting_work() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        Store::new(home.path()).create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices {
            lead_handout: Some(serde_json::from_value(json!({
                "parts":[{"name":"Ben","task":"Review the notes"}], "go":true
            })).unwrap()),
            ..Default::default()
        });
        let chat = start(home.path().to_owned(), kept, voices.clone(), TimeZone::UTC);
        chat.ask(Request::Send {
            text: "Plan only. Do not start work.".into(), named: None, pasted: None,
        }).await.unwrap();
        settled(&chat, |s| !s.state.discussing && s.kept.record.pending_handout.is_none()
            && s.kept.messages.iter().any(|m| m.tasks.is_some())).await;
        let snapshot = chat.snapshot();
        let task = &snapshot.kept.messages.iter().find_map(|m| m.tasks.as_ref()).unwrap()[0];
        assert_eq!(task.bot, "bot_b");
        assert_eq!(task.state, super::super::store::TaskState::Proposed, "{:?}", voices.told());
        let card = snapshot.kept.messages.iter().find(|m| m.tasks.is_some()).unwrap();
        assert_eq!(task.source, None);
        chat.ask(Request::StartWork(card.id.clone())).await.unwrap();
        settled(&chat, |s| s.kept.messages.iter().flat_map(|m| m.tasks.iter().flatten()).any(|t| t.id == task.id && t.state == super::super::store::TaskState::Done)).await;
        let snapshot = chat.snapshot();
        let started = snapshot.kept.messages.iter().find(|m| m.id == card.id).unwrap();
        assert_eq!(started.tasks.as_ref().unwrap()[0].source, Some(WorkSource::User));
    }

    #[tokio::test]
    async fn bot_page_listed_lead_can_assign_work_but_a_pass_cannot() {
        for passed in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let kept = kept_fixture(home.path());
            std::fs::write(home.path().join("bots/bot_b/bot.json"),
                json!({"kuvo":1,"id":"bot_b","name":"Ben","takesWorkFrom":["bot_a"]}).to_string()).unwrap();
            Store::new(home.path()).create(&kept).unwrap();
            let voices = Arc::new(FixtureVoices {
                lead_passed: passed,
                lead_handout: Some(serde_json::from_value(json!({
                    "parts":[{"name":"Ben","task":"Review"}], "go":true
                })).unwrap()),
                ..Default::default()
            });
            let chat = start(home.path().to_owned(), kept, voices.clone(), TimeZone::UTC);
            chat.ask(Request::Send { text: "Review".into(), named: None, pasted: None }).await.unwrap();
            settled(&chat, |s| !s.state.discussing && s.kept.record.pending_handout.is_none()
                && (passed || s.kept.messages.iter().flat_map(|m| m.tasks.iter().flatten()).any(|t| t.state == super::super::store::TaskState::Done))).await;
            let snapshot = chat.snapshot();
            let card = snapshot.kept.messages.iter().find(|m| m.tasks.is_some());
            assert_eq!(card.is_none(), passed);
            if let Some(card) = card {
                let part = &card.tasks.as_ref().unwrap()[0];
                assert_eq!(part.source, Some(WorkSource::Lead("bot_a".into())));
                assert_eq!(part.bot, "bot_b");
            }
        }
    }

    #[tokio::test]
    async fn a_chat_that_cannot_keep_its_discussion_does_not_start_a_bot() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        let group = kept.record.group.id.clone();
        let store = Store::new(home.path());
        store.create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices::default());
        let chat = start(home.path().to_owned(), kept, voices.clone(), TimeZone::UTC);
        let file = home.path().join("groups").join(&group).join("group.json");
        let record = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let error = chat.ask(Request::Send { text: "Do the work".into(), named: None, pasted: None }).await.unwrap_err();
        assert_eq!(error.status, http::StatusCode::SERVICE_UNAVAILABLE);
        assert!(error.message.contains("message was kept"), "{}", error.message);
        assert!(!chat.snapshot().state.discussing);
        assert_eq!(chat.snapshot().kept.messages[0].text, "Do the work");
        assert!(voices.told().is_empty());
        assert_eq!(chat.ask(Request::KeepGoing).await.unwrap_err().status, http::StatusCode::SERVICE_UNAVAILABLE);
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, record).unwrap();
        chat.ask(Request::KeepGoing).await.unwrap();
        settled(&chat, |snapshot| !snapshot.state.discussing && snapshot.kept.record.turning.is_none()
            && snapshot.kept.messages.iter().any(|message| message.text == "We can do that.")).await;
        let kept = store.read(&group).unwrap().unwrap();
        assert_eq!(kept.messages.iter().filter(|message| message.text == "Do the work").count(), 1);
        assert!(voices.told()[0].2.text.contains("Do the work"));
    }

    #[tokio::test]
    async fn recovery_does_not_duplicate_an_answer_already_kept_before_the_record_save_failed() {
        let home = tempfile::tempdir().unwrap();
        let mut kept = kept_fixture(home.path());
        let group = kept.record.group.id.clone();
        let store = Store::new(home.path());
        kept.record.turning = Some(Turning {
            bot: "bot_a".into(), session: "ses_own_bot_a".into(), agents: true,
            prompt: "msg_kept".into(), sent: 1, wrap_up: None, round_message: None,
        });
        kept.record.talking = true;
        let mut message = Runner::new_message("We can do that.".into(), Kind::Message, Some("bot_a".into()), None).unwrap();
        message.other.insert("turnPrompt".into(), json!("msg_kept"));
        kept.messages.push(message);
        store.create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices::default());
        let chat = start(home.path().to_owned(), kept, voices, TimeZone::UTC);
        settled(&chat, |snapshot| snapshot.kept.record.turning.is_none()).await;
        let kept = store.read(&group).unwrap().unwrap();
        assert!(kept.record.turning.is_none());
        assert_eq!(kept.messages.len(), 1);
        assert_eq!(kept.messages[0].text, "We can do that.");
    }

    #[tokio::test]
    async fn each_bot_is_told_in_its_own_conversation_and_its_answer_is_posted() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        let group = kept.record.group.id.clone();
        let store = Store::new(home.path());
        store.create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices::default());
        let chat = start(home.path().to_owned(), kept, voices.clone(), TimeZone::UTC);
        chat.ask(Request::Send {
            text: "/compact means ordinary words".into(),
            named: None,
            pasted: None,
        })
        .await
        .unwrap();
        settled(&chat, |snapshot| {
            !snapshot.state.discussing && snapshot.kept.messages.len() == 2
        })
        .await;
        let kept = store.read(&group).unwrap().unwrap();
        assert_eq!(kept.messages[0].text, "/compact means ordinary words");
        assert_eq!(kept.messages[1].text, "We can do that.");
        assert!(kept.record.group.seats.is_empty());
        let told = voices.told();
        let (bot, _, first) = &told[0];
        assert_eq!(bot, "bot_a");
        assert_eq!(first.from, "Plan");
        assert!(first.text.starts_with("[Group chat \"Plan\", with the user, Ben and you. You lead it.]"), "{}", first.text);
        assert!(first.text.contains("/compact means ordinary words"));
        assert_eq!(first.card.as_deref(), Some("User: /compact means ordinary words"));
        let (bot, _, second) = &told[1];
        assert_eq!(bot, "bot_b");
        assert!(second.text.contains("Ada leads it."));
        let id = kept.messages[0].id.clone();
        assert_eq!(
            chat.ask(Request::Undo(id)).await.unwrap()["text"],
            "/compact means ordinary words"
        );
        assert!(store.read(&group).unwrap().unwrap().messages.is_empty());
        chat.ask(Request::Delete).await.unwrap();
        assert!(store.read(&group).unwrap().is_none());
    }

    #[tokio::test]
    async fn a_messages_pasted_parts_are_kept_with_its_trimmed_words_and_listed() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        let group = kept.record.group.id.clone();
        let store = Store::new(home.path());
        store.create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices::default());
        let chat = start(home.path().to_owned(), kept, voices, TimeZone::UTC);
        // (Pasted from a terminal, it ends in a newline; the words are kept trimmed.)
        chat.ask(Request::Send {
            text: "  Here's the log:\n\nline 1\nline 2\n".into(),
            named: None,
            pasted: Some(json!([{"start":19,"end":33},{"start":25,"end":30}])),
        })
        .await
        .unwrap();
        settled(&chat, |snapshot| {
            !snapshot.state.discussing && snapshot.kept.messages.len() == 2
        })
        .await;
        let kept = store.read(&group).unwrap().unwrap();
        assert_eq!(kept.messages[0].text, "Here's the log:\n\nline 1\nline 2");
        assert_eq!(kept.messages[0].pasted, [Pasted { start: 17, end: 30 }]);
        // (A bot's answer has none.)
        assert!(kept.messages[1].pasted.is_empty());
        let snapshot = chat.snapshot();
        let shown = view::chat(&snapshot.kept, &[], &snapshot.state, true).unwrap();
        assert_eq!(shown["messages"][0]["pasted"], json!([{"start":17,"end":30}]));
        assert!(shown["messages"][1].get("pasted").is_none());
    }

    // #5289: after one message from you, two bots that name each other in every answer speak
    // lead + 1 + 1 times, then the chat waits; it used to go on until the guard paused it.
    #[tokio::test]
    async fn one_message_opens_one_round_even_when_bots_name_each_other() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        Store::new(home.path()).create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices {
            naming: true,
            ..Default::default()
        });
        let chat = start(home.path().to_owned(), kept, voices.clone(), TimeZone::UTC);
        for (text, count) in [("Is the server ready?", 4), ("And the backups?", 8)] {
            chat.ask(Request::Send {
                text: text.into(),
                named: None,
                pasted: None,
            })
            .await
            .unwrap();
            settled(&chat, |snapshot| {
                !snapshot.state.discussing && snapshot.kept.messages.len() >= count
            })
            .await;
        }
        let snapshot = chat.snapshot();
        let authors: Vec<_> = snapshot
            .kept
            .messages
            .iter()
            .map(|message| message.author.as_deref())
            .collect();
        let round = [None, Some("bot_a"), Some("bot_b"), Some("bot_a")];
        assert_eq!(authors, [round, round].concat());
        assert!(!snapshot.state.paused, "The round ended on its own.");
    }

    // #5290: a bot's own words in its group come back to it neither in what it's told nor on
    // its card, and the answer it posted is marked so in its own conversation.
    #[tokio::test]
    async fn a_bot_is_not_told_its_own_words_again_and_its_posted_answer_is_marked() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        let group = kept.record.group.id.clone();
        Store::new(home.path()).create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices::default());
        let chat = start(home.path().to_owned(), kept, voices.clone(), TimeZone::UTC);
        for (text, count) in [("First", 2), ("Second", 4)] {
            chat.ask(Request::Send {
                text: text.into(),
                named: None,
                pasted: None,
            })
            .await
            .unwrap();
            settled(&chat, |snapshot| {
                !snapshot.state.discussing && snapshot.kept.messages.len() >= count
            })
            .await;
        }
        let told = voices.told();
        let (_, _, second) = told
            .iter()
            .find(|(bot, _, told)| {
                bot == "bot_a" && told.text.contains("Second")
            })
            .unwrap();
        assert_eq!(second.card.as_deref(), Some("User: Second"));
        assert!(!second.text.contains("We can do that."), "{}", second.text);
        // (Ben's explicit pass posted nothing and marks nothing.)
        let posted = Posted {
            group,
            title: "Plan".into(),
        };
        let marked = || (String::from("bot_a"), vec!["row_bot_a".to_owned()], posted.clone());
        tokio::time::timeout(Duration::from_secs(5), async {
            while voices.posted.lock().unwrap().len() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(*voices.posted.lock().unwrap(), vec![marked(), marked()]);
    }

    #[tokio::test]
    async fn a_message_sent_while_a_bot_answers_waits_for_its_next_turn_and_a_stopped_turn_posts_nothing()
     {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        let id = kept.record.group.id.clone();
        let store = Store::new(home.path());
        store.create(&kept).unwrap();
        let voices = Arc::new(FixtureVoices {
            hold: true,
            ..Default::default()
        });
        let chat = start(home.path().into(), kept, voices.clone(), TimeZone::UTC);
        chat.ask(Request::Send {
            text: "First question".into(),
            named: None,
            pasted: None,
        })
        .await
        .unwrap();
        settled(&chat, |snapshot| {
            snapshot.kept.record.group.heard.contains_key("bot_a")
        })
        .await;
        chat.ask(Request::Send {
            text: "New direction".into(),
            named: None,
            pasted: None,
        })
        .await
        .unwrap();
        let saved = store.read(&id).unwrap().unwrap();
        assert_eq!(saved.record.group.heard["bot_a"], saved.messages[0].id);
        assert_eq!(voices.told().len(), 1);
        chat.ask(Request::Stop).await.unwrap();
        let final_chat = chat.snapshot();
        assert!(!final_chat.state.discussing);
        assert_eq!(final_chat.kept.messages.len(), 2);
        assert!(
            final_chat
                .kept
                .messages
                .iter()
                .all(|message| message.author.is_none())
        );
        chat.ask(Request::Delete).await.unwrap();
    }

    #[tokio::test]
    async fn a_busy_bot_shows_busy_until_it_has_the_message() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        Store::new(home.path()).create(&kept).unwrap();
        let until = Arc::new(tokio::sync::Notify::new());
        let voices = Arc::new(FixtureVoices {
            busy_until: Some(until.clone()),
            ..Default::default()
        });
        let chat = start(home.path().into(), kept, voices, TimeZone::UTC);
        chat.ask(Request::Send {
            text: "Anyone free?".into(),
            named: None,
            pasted: None,
        })
        .await
        .unwrap();
        settled(&chat, |snapshot| snapshot.state.busy).await;
        let shown = view::chat(&chat.snapshot().kept, &[], &chat.snapshot().state, false).unwrap();
        assert_eq!(shown["busy"], true);
        assert_eq!(shown["speaking"], "bot_a");
        until.notify_one();
        // Ada answers once she has it; Ben, next, is busy in turn.
        settled(&chat, |snapshot| {
            snapshot.kept.messages.len() == 2
                && snapshot.state.speaking.as_deref() == Some("bot_b")
        })
        .await;
        assert_eq!(chat.snapshot().kept.messages[1].text, "We can do that.");
        chat.ask(Request::Stop).await.unwrap();
        chat.ask(Request::Delete).await.unwrap();
    }

    #[tokio::test]
    async fn a_bot_whose_conversation_you_stopped_shows_stopped_and_hears_only_once_it_reads() {
        let home = tempfile::tempdir().unwrap();
        let kept = kept_fixture(home.path());
        Store::new(home.path()).create(&kept).unwrap();
        let until = Arc::new(tokio::sync::Notify::new());
        let voices = Arc::new(FixtureVoices {
            busy_until: Some(until.clone()),
            stopped: true,
            ..Default::default()
        });
        let chat = start(home.path().into(), kept, voices, TimeZone::UTC);
        chat.ask(Request::Send {
            text: "Anyone free?".into(),
            named: None,
            pasted: None,
        })
        .await
        .unwrap();
        settled(&chat, |snapshot| snapshot.state.busy).await;
        let snapshot = chat.snapshot();
        assert_eq!(snapshot.state.stopped, ["bot_a"]);
        assert!(
            !snapshot.kept.record.group.heard.contains_key("bot_a"),
            "not heard while it waits"
        );
        until.notify_one();
        settled(&chat, |snapshot| snapshot.kept.messages.len() == 2).await;
        let snapshot = chat.snapshot();
        assert!(!snapshot.state.stopped.contains(&"bot_a".to_owned()));
        assert_eq!(snapshot.kept.record.group.heard["bot_a"], snapshot.kept.messages[0].id);
        chat.ask(Request::Stop).await.unwrap();
        chat.ask(Request::Delete).await.unwrap();
    }

    #[tokio::test]
    async fn a_saved_turn_is_followed_on_restart_without_asking_again() {
        let home = tempfile::tempdir().unwrap();
        let mut kept = kept_fixture(home.path());
        let question = Runner::new_message("Question".into(), Kind::Message, None, None).unwrap();
        kept.record
            .group
            .heard
            .insert("bot_a".into(), question.id.clone());
        kept.messages.push(question);
        kept.record.talking = true;
        kept.record.turning = Some(Turning {
            bot: "bot_a".into(),
            session: "ses_own_bot_a".into(),
            agents: true,
            prompt: "msg_previous".into(),
            sent: 1,
            wrap_up: None,
            round_message: None,
        });
        let store = Store::new(home.path());
        store.create(&kept).unwrap();
        let id = kept.record.group.id.clone();
        let voices = Arc::new(FixtureVoices::default());
        let chat = start(home.path().into(), kept, voices.clone(), TimeZone::UTC);
        settled(&chat, |snapshot| {
            snapshot.kept.messages.len() == 2 && snapshot.kept.record.turning.is_none()
        })
        .await;
        assert!(voices.told().is_empty());
        let saved = store.read(&id).unwrap().unwrap();
        assert_eq!(saved.messages[1].text, "We can do that.");
        assert!(saved.record.paused);
        chat.ask(Request::Delete).await.unwrap();
    }

    #[tokio::test]
    async fn a_bot_that_had_a_seat_is_told_the_whole_chat_in_its_own_conversation_and_the_seat_goes()
     {
        let home = tempfile::tempdir().unwrap();
        let mut kept = kept_fixture(home.path());
        let question = Runner::new_message("Question".into(), Kind::Message, None, None).unwrap();
        let group = &mut kept.record.group;
        group.seats.insert("bot_a".into(), "ses_seat_a".into());
        group.agent_seats = Some(vec!["ses_seat_a".into()]);
        group.heard.insert("bot_a".into(), question.id.clone());
        kept.messages.push(question);
        kept.record.talking = true;
        kept.record.turning = Some(Turning {
            bot: "bot_a".into(),
            session: "ses_seat_a".into(),
            agents: true,
            prompt: "msg_in_the_seat".into(),
            sent: 1,
            wrap_up: None,
            round_message: None,
        });
        let store = Store::new(home.path());
        store.create(&kept).unwrap();
        let id = kept.record.group.id.clone();
        let voices = Arc::new(FixtureVoices::default());
        let chat = start(home.path().into(), kept, voices.clone(), TimeZone::UTC);
        settled(&chat, |snapshot| snapshot.kept.record.turning.is_none()).await;
        assert_eq!(chat.snapshot().kept.messages.len(), 1);
        chat.ask(Request::Send {
            text: "And now?".into(),
            named: None,
            pasted: None,
        })
        .await
        .unwrap();
        settled(&chat, |snapshot| {
            !snapshot.state.discussing && snapshot.kept.messages.len() >= 3
        })
        .await;
        let (bot, _, told) = &voices.told()[0];
        assert_eq!(bot, "bot_a");
        assert!(told.text.contains("Everything said in \"Plan\" so far"), "{}", told.text);
        assert!(told.text.contains("Question") && told.text.contains("And now?"));
        assert_eq!(*voices.retired.lock().unwrap(), ["ses_seat_a"]);
        let saved = store.read(&id).unwrap().unwrap();
        assert!(saved.record.group.seats.is_empty());
        assert_eq!(saved.record.group.agent_seats, Some(vec![]));
        chat.ask(Request::Delete).await.unwrap();
    }
}
