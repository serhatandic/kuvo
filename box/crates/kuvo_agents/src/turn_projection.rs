//! The portable transcript of a running adapter turn.

mod bills;
pub(crate) use bills::Bills;
mod pieces;

use crate::{
    runtime::AdapterCall,
    session::{
        Again, EventEnvelope, MessageRead, ModelRef, Outcome, PlanLimitReading, Prompt, PromptDelivery, TextKind, ToolOutput,
        ToolState, TurnError, TurnEvent, TurnInput, TurnKind, TurnResult, Usage,
    },
    session_store::{SessionStore, close_rows},
    turn_runtime::TurnWriter,
    turn_told::{self, Block, Compaction, Tell, Told},
};
use kuvo_store::bot_note;
use serde_json::{Map, Value, json};
use std::{collections::{BTreeMap, BTreeSet}, io, sync::Arc};

pub(crate) const REPLAY_GAP_NOTICE: &str =
    "Part of this reply is missing because Kuvo couldn’t recover it after reconnecting.";

/// Where the plan limits a turn heard go: the limits ring (5.4). `account`:
/// the agent account the turn runs on.
pub trait PlanLimits: Send + Sync {
    fn heard(&self, _account: &str, _reading: &PlanLimitReading) {}
    fn finished(&self, _account: &str) {}
}

/// No ring yet: what's heard goes nowhere.
pub struct Unheard;

impl PlanLimits for Unheard {}

/// A message its agent took and doesn't say when it reads.
struct Unread {
    id: String,
    /// The model was asked for the step after the last one already, so without this message:
    /// it's read after that one.
    next_under_way: bool,
    /// How far its agent was as it took it: the step, its last part, and how much of that.
    at: (usize, usize, usize),
}

type AcceptedStart = Arc<dyn Fn() -> AdapterCall<'static, ()> + Send + Sync>;

pub(crate) struct Projection {
    store: SessionStore,
    session: String,
    turn: String,
    agent: String,
    model: ModelRef,
    next: u64,
    current: Option<usize>,
    steps: Vec<Step>,
    calls: BTreeMap<String, (usize, usize)>,
    compact: Option<Value>,
    /// A summary just ended, before the model's next step: a second word of it is the same one.
    just_compacted: bool,
    /// The note written last, when nothing has come since: the same again isn't written twice.
    last_notice: Option<String>,
    /// A recovered turn's rows as an earlier resident wrote them. Its
    /// replay writes them again, by the same IDs.
    prior: BTreeMap<String, Value>,
    // Notices the holder didn't repeat before an answer. Keep their slots
    // until idle commits so another restart finds the same step IDs.
    skipped_notices: Vec<String>,
    pieces: pieces::Pieces,
    /// Earlier native attempts in an old recovered turn are not replayed.
    replay_from: u64,
    /// How often its process went and it was tried again, under an earlier resident.
    restarts: u32,
    /// What this turn used and cost, added to the session's as it ends.
    bills: Bills,
    /// A summary you asked for: its row (the turn's own ID) says how it went,
    /// and the conversation's last outcome stays as it was.
    summary: bool,
    /// Why it was summarized: `manual` when you asked, `auto` when Kuvo did at the limit.
    summary_reason: &'static str,
    /// A subagent's turn: what it saw isn't its conversation's agent's to note.
    child: bool,
    /// A parent can release its native replay once the child's final rows
    /// are durable, even if the transcript database is still busy.
    pub(crate) child_end: Option<tokio::sync::oneshot::Sender<io::Result<()>>>,
    /// A bot's: its words are told without the mark a note of its begins with (`bot_note`).
    bot: bool,
    pub(crate) delivery: PromptDelivery,
    pub(crate) submission: Option<Arc<crate::turn_sink::Submission>>,
    summary_started: Option<u64>,
    snapshots: Option<crate::session_store::TurnSnapshots>,
    limits: Arc<dyn PlanLimits>,
    /// Where what's written is told, and what waits for its write to be told.
    tell: Option<Tell>,
    told: Vec<Told>,
    /// Its model was retried since its words last streamed.
    retried: bool,
    /// Rows streamed but not saved yet, by id, and since when: saved at most every `SAVE_EVERY`,
    /// and before anything else is written (told at once all the same).
    unsaved: Vec<Value>,
    /// True only while the entire pending write is live, unfinished text.
    only_text: bool,
    progress: kuvo_store::sqlite::WalBatch,
    unsaved_since: Option<tokio::time::Instant>,
    /// Since when its saves have found its database held by another.
    held_since: Option<tokio::time::Instant>,
    /// A conversation's own turn, once under way: what ends its wait for a held database. Until
    /// then (and for a turn that never runs) each save is tried once.
    waits: Option<Waits>,
    accepted_start: Option<AcceptedStart>,
    /// Its agent showed that it has the message the turn starts with (`Line::starting`).
    pub(crate) heard: bool,
    /// What its agent took and won't say when it reads, in the order it took it.
    unread: Vec<Unread>,
    /// What its agent said it read.
    read: BTreeSet<String>,
    /// What its agent keeps past this turn's end (`MessageRead::NextTurn`).
    kept: Vec<String>,
    /// What its agent took and hasn't named yet (`MessageRead::Later`).
    later: BTreeSet<String>,
    /// Its agent ended the turn itself, its process still there: what it says nothing of, it has.
    pub(crate) ended_by_agent: bool,
    /// An earlier resident began it: what its agent took then may have gone unnoticed.
    recovered: bool,
    /// Rows of messages read, or unread at its end, not out of the line yet: ID, row, and how each
    /// leaves it.
    recorded: Vec<(String, Value, crate::inbox::Left)>,
    /// What's said now happens now, rather than while no box heard it.
    live: bool,
    /// The steps of `prior` a message stands right after: its replay breaks there too, so each
    /// row it writes again is the one it was.
    breaks: BTreeSet<String>,
}

/// What ends an own turn's wait for its database: Stop, or its resident making way for the next.
pub(crate) struct Waits {
    pub pause: Arc<std::sync::OnceLock<&'static str>>,
    pub stop: tokio_util::sync::CancellationToken,
    pub making_way: tokio_util::sync::CancellationToken,
    /// Its Stop is the person's Send Now: another message goes next.
    pub superseded: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Waits {
    fn ended(&self) -> bool {
        self.stop.is_cancelled() || self.making_way.is_cancelled()
    }
}

/// What a write does when another holds its database.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    /// Its rows are kept here, told at once, and saved with a later write (`save_at`).
    Kept,
    /// It waits until they're saved: what's done next counts on them being on disk. Its wait
    /// ended (`Waits`), it's tried once more, and if that's refused they're kept as `Kept` keeps
    /// them, and it says they aren't saved.
    Saved,
    /// As `Saved`, for the save that settles an accepted start, which can be left unsettled: its
    /// wait ended, it's `Kept` (what's kept goes with a later save).
    Settling,
    /// The turn's end, which nothing is written after: it waits until it's saved, or fails.
    Finished,
}

/// How often a step that streams is saved, at most (each piece is told as it comes).
pub(crate) const SAVE_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// How long a turn's saves wait in all for a database another holds, before the turn fails.
const HELD_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
/// How soon its end, which can't go on without its save, tries again.
const HELD_AGAIN: std::time::Duration = std::time::Duration::from_millis(100);
/// How long one try of a turn under way waits for its held database, between the waits Stop and
/// an update end (`Waits`): a try can't be cut short itself.
const HELD_TRY: std::time::Duration = std::time::Duration::from_millis(20);
/// How long one try of any other waits; and how long a save its turn waits for, once Stop or an
/// update ended its wait, is tried again (as a moment's writer elsewhere is waited for).
const WRITE_TRY: std::time::Duration = std::time::Duration::from_secs(1);

impl Projection {
    /// Recovery can write rows before the first event, including a replay gap.
    pub(crate) async fn start_child(
        store: SessionStore,
        session: String,
        agent: String,
        input: &TurnInput,
    ) -> io::Result<Self> {
        Self::begin(store, session, agent, input, None, None, 0, true).await
    }

    /// What it writes is told to `tell` as it's written: the words as they stream.
    pub(crate) fn telling(mut self, tell: Tell) -> Self {
        self.tell = Some(tell);
        self
    }

    /// Its turn is under way: its saves wait out a held database until `waits` ends that.
    pub(crate) fn waiting(mut self, waits: Waits) -> Self {
        self.waits = Some(waits);
        self
    }

    pub(crate) fn on_accepted_start(mut self, accept: AcceptedStart) -> Self {
        self.accepted_start = Some(accept);
        self
    }

    pub(crate) fn awaiting_start(&self) -> bool {
        self.accepted_start.is_some()
    }

    /// The agent has the message the turn starts with, or the turn ended: no restart sends it again.
    async fn started(&self, over: bool) {
        if let Err(error) = self.store.start_settled(&self.session, &self.turn, over).await {
            eprintln!("Kuvo could not settle the start in {}: {error}", self.session);
        }
    }

    async fn settle_start(&mut self) {
        if let Some(accepted) = self.accepted_start.take() {
            if let Err(error) = accepted().await {
                eprintln!("Kuvo could not settle the saved start in {}: {error}", self.session);
                self.accepted_start = Some(accepted);
            }
        }
    }

    pub(crate) fn with_snapshots(mut self, snapshots: crate::session_store::TurnSnapshots) -> Self {
        self.snapshots = Some(snapshots);
        self
    }

    /// The plan limits its turn hears go to `limits` (the limits ring, 5.4).
    pub(crate) fn with_limits(mut self, limits: Arc<dyn PlanLimits>) -> Self {
        self.limits = limits;
        self
    }

    pub(crate) async fn start(
        store: SessionStore,
        session: String,
        agent: String,
        input: &TurnInput,
        shown: Option<&Prompt>,
        note: Option<crate::inbox::RowDetails>,
    ) -> io::Result<Self> {
        Self::start_at(store, session, agent, input, shown, note, 0).await
    }

    pub(crate) async fn start_at(
        store: SessionStore,
        session: String,
        agent: String,
        input: &TurnInput,
        shown: Option<&Prompt>,
        note: Option<crate::inbox::RowDetails>,
        replay_from: u64,
    ) -> io::Result<Self> {
        Self::begin(store, session, agent, input, shown, note, replay_from, false).await
    }

    async fn begin(
        store: SessionStore,
        session: String,
        agent: String,
        input: &TurnInput,
        shown: Option<&Prompt>,
        note: Option<crate::inbox::RowDetails>,
        replay_from: u64,
        child: bool,
    ) -> io::Result<Self> {
        // The holder replays only its newest process attempt. Earlier output
        // belongs to the same logical turn, but must not be overwritten by it.
        let prefix = row_prefix(&input.id);
        let index = |id: &str| id.strip_prefix(&prefix)?.parse::<u64>().ok();
        let mut prior = BTreeMap::new();
        let mut bills = Bills::default();
        let retry = input.is_retry();
        let (mut replay_from, mut restarts) = (replay_from, 0);
        if retry || matches!(input.kind, TurnKind::Recover { .. }) {
            for row in store.turn_messages(&session, prefix.clone()).await? {
                let Some(id) = row["id"].as_str() else { continue };
                let Some(number) = index(id) else { continue };
                bills.restore(id, &row);
                let kuvo = &row["metadata"]["kuvo"];
                let attempt = kuvo["nativeAttempt"] == true;
                if retry || attempt {
                    // A retry starts below all previous attempts. A replay
                    // repeats only the last one. Both keep all their bills.
                    replay_from = replay_from.max(number);
                    restarts += u32::from(retry && attempt && kuvo["switched"] != true);
                } else if number > replay_from {
                    prior.insert(id.to_owned(), row);
                }
            }
            prior.retain(|id, _| index(id).is_some_and(|i| i > replay_from));
        }
        let breaks = if prior.is_empty() {
            BTreeSet::new()
        } else {
            store.read_after(&session, prefix.clone()).await?
        };
        let projection = Self {
            store,
            session,
            turn: input.id.clone(),
            agent,
            model: input.model.clone(),
            next: replay_from,
            current: None,
            steps: Vec::new(),
            calls: BTreeMap::new(),
            compact: None,
            just_compacted: false,
            last_notice: None,
            pieces: pieces::Pieces::from_saved(&prior),
            prior,
            skipped_notices: Vec::new(),
            replay_from,
            restarts,
            bills,
            summary: false,
            summary_reason: "manual",
            child,
            child_end: None,
            bot: input.bot,
            submission: None,
            delivery: match input.kind {
                TurnKind::AgentStarted => PromptDelivery::AgentStarted,
                TurnKind::Recover { .. } => PromptDelivery::Sent,
                _ => PromptDelivery::Unsent,
            },
            summary_started: None,
            snapshots: None,
            limits: Arc::new(Unheard),
            tell: None,
            told: Vec::new(),
            retried: false,
            unsaved: Vec::new(),
            only_text: false,
            progress: Default::default(),
            unsaved_since: None,
            held_since: None,
            waits: None,
            accepted_start: None,
            heard: false,
            unread: Vec::new(),
            read: BTreeSet::new(),
            kept: Vec::new(),
            later: BTreeSet::new(),
            ended_by_agent: true,
            recovered: matches!(input.kind, TurnKind::Recover { .. }),
            recorded: Vec::new(),
            live: true,
            breaks,
        };
        let mut projection = projection;
        projection.summary = match &input.kind {
            TurnKind::Compact { automatic } => {
                projection.summary_reason = if *automatic { "auto" } else { "manual" };
                true
            }
            // A summary taken up again: its row is there, under the turn's own ID.
            TurnKind::Recover { .. } => {
                let saved = projection
                    .store
                    .turn_messages(&projection.session, input.id.clone())
                    .await?;
                if replay_from == 0 && saved.iter().any(|row| row["id"] == input.id
                    && row["type"] == "synthetic" && row["metadata"]["source"] == "agent")
                {
                    projection.delivery = PromptDelivery::AgentStarted;
                }
                let summary = saved
                    .iter()
                    .find(|row| row["id"] == input.id.as_str() && row["type"] == "compaction");
                projection.summary_started =
                    summary.and_then(|row| row["time"]["created"].as_u64());
                if summary.is_some_and(|row| row["reason"] == "auto") {
                    projection.summary_reason = "auto";
                }
                summary.is_some()
            }
            _ => false,
        };
        if matches!(&input.kind, TurnKind::Recover { note } if note.replay_gap) {
            // Full replay normally regenerates the saved rows by ID. When its
            // beginning was evicted, keep those rows instead of overwriting
            // them with an unrelated suffix, and continue below a gap notice.
            let closed = projection.rows(&TurnEvent::ReplayGap);
            projection.write(closed).await?;
        }
        if matches!(input.kind, TurnKind::Compact { .. }) {
            let created = now();
            projection.summary_started = Some(created);
            projection
                .write(vec![json!({
                    "type":"compaction", "id":input.id, "time":{"created":created},
                    "status":"running", "reason":projection.summary_reason
                })])
                .await?;
        }
        let prompt = match &input.kind {
            // (A retry's message is in the conversation already.)
            TurnKind::Prompt(_) if retry => None,
            TurnKind::Prompt(prompt) => Some(shown.unwrap_or(prompt)),
            TurnKind::AgentStarted => shown,
            _ => None,
        };
        if let Some(prompt) = prompt {
            let mut row = user(prompt);
            if let Some(note) = note {
                note.apply(&mut row);
            }
            projection.write(vec![row]).await?;
        }
        Ok(projection)
    }

    pub(crate) fn replay_from(&self) -> u64 {
        self.replay_from
    }

    pub(crate) fn restarts(&self) -> u32 {
        self.restarts
    }

    /// The row that marks where the next attempt begins.
    pub(crate) async fn restart_attempt(&mut self, why: Again) -> io::Result<String> {
        self.calls.clear();
        self.just_compacted = false;
        // Stop can arrive during the delay, before the next adapter even opens.
        self.delivery = PromptDelivery::Unsent;
        self.heard = false;
        // The next holder replays only its own native attempt.
        let id = self.id();
        let mut kuvo = json!({"notice":true,"nativeAttempt":true});
        let text = match why {
            Again::Process => "The agent's process was interrupted. Resuming the turn.",
            Again::Switched => "Going on with the turn on another model.",
        }.to_owned();
        self.bills.next_attempt(&id, &mut kuvo);
        self.last_notice = Some(text.clone());
        if why == Again::Switched {
            // (The conversation says who switched it already: this only marks the place.)
            kuvo["switched"] = json!(true);
        } else {
            self.told.push(Told::Notice(text.clone()));
        }
        // (On disk before the next resident may be handed the next attempt, after it.)
        self.write_saved(vec![json!({
            "type":"synthetic", "id": id, "text": text,
            "time":{"created":now()}, "metadata":{"kuvo":kuvo}
        })]).await?;
        self.replay_from = self.next;
        Ok(id)
    }

    /// What it does from here on is `model`'s: its rows, its usage and its plan's limits.
    pub(crate) fn go_on_with(&mut self, model: ModelRef) {
        if model.provider != self.model.provider
            && crate::accounts::Provider::of_model(&self.model.provider)
                .is_some_and(|provider| provider.kind != crate::accounts::AgentKind::OpenCode)
        {
            self.limits.finished(&self.model.provider);
        }
        self.model = model;
    }

    pub(crate) async fn finish(&mut self, result: TurnResult) -> io::Result<()> {
        self.apply(&EventEnvelope {
            position: None,
            delivery: crate::session::Delivery::Live,
            event: TurnEvent::Finished(result),
        })
        .await
    }
    /// A maker lost its process, or was left for another model. Keep its partial steps and what it
    /// saw, but not an idle row, a second user row, or a second repository snapshot. The next maker
    /// continues this writer.
    pub(crate) async fn finish_attempt(&mut self, result: &TurnResult, why: Again) -> io::Result<()> {
        let result = &self.finish_steers(result).await?;
        let error = match &result.outcome {
            Outcome::Failed(error) => Some(error.clone()),
            _ => None,
        };
        let mut rows = self
            .finish_compaction(false)
            .into_iter()
            .collect::<Vec<_>>();
        rows.extend(self.finish_step(None, None, error));
        rows.extend(self.stop_tools_as("aborted", match why {
            Again::Process => "The agent's process was interrupted.",
            Again::Switched => "Stopped to go on with another model.",
        }));
        self.end_replay(&mut rows, Words::Partial);
        let last = if self.next == 0 {
            self.turn.clone()
        } else {
            format!("{}{}", row_prefix(&self.turn), self.next)
        };
        // Save the partial attempt before the cursor checks its actual work.
        self.write_saved(rows).await?;
        self.note_seen(&last, result).await?;
        if result.took_prompt {
            self.settle_start().await;
            self.started(false).await;
        }
        Ok(())
    }

    /// When what streamed since the last save is due to be saved, if anything waits.
    pub(crate) fn save_at(&self) -> Option<tokio::time::Instant> {
        self.unsaved_since.map(|since| since + SAVE_EVERY)
    }

    /// What streamed since the last save, saved now.
    pub(crate) async fn save(&mut self) -> io::Result<()> {
        let text = self.only_text && self.accepted_start.is_none()
            && self.recorded.is_empty() && self.held_since.is_none();
        self.commit(Vec::new(), Held::Kept, text).await?;
        self.leave_recorded().await;
        Ok(())
    }

    /// `save`, for a writer about to leave its turn to the next resident: tried once, now. What
    /// another's hold refuses isn't waited for (the next one may be writing by then).
    pub(crate) async fn save_last(&mut self) -> io::Result<()> {
        self.unsaved_since = None;
        self.write(Vec::new()).await?;
        self.leave_recorded().await;
        if self.unsaved.is_empty() {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::WouldBlock, "something else is using its database"))
        }
    }

    /// A piece streamed (words, or a tool's input as it's written): told now, saved with the
    /// next write or once `SAVE_EVERY` has gone by.
    async fn stream(&mut self, rows: Vec<Value>, text: bool) -> io::Result<()> {
        self.only_text = text && (self.unsaved.is_empty() || self.only_text);
        self.keep_unsaved(rows, if text { Words::Live } else { Words::Partial });
        let since = *self.unsaved_since.get_or_insert_with(tokio::time::Instant::now);
        if since.elapsed() >= SAVE_EVERY {
            return self.save().await;
        }
        self.tell();
        Ok(())
    }

    async fn write(&mut self, rows: Vec<Value>) -> io::Result<()> {
        self.write_checkpointed(rows, Held::Kept).await.map(drop)
    }

    /// `write`, on disk when it returns (with what streamed before): what's done next counts on it.
    async fn write_saved(&mut self, rows: Vec<Value>) -> io::Result<()> {
        if self.write_checkpointed(rows, Held::Saved).await? {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::WouldBlock, "Something else is using the conversation's database."))
        }
    }

    /// A turn's rows aren't given up because another holds its database (a subagent's, or its own
    /// once under way): they're kept here, told at once, and saved with a later write
    /// (`save_at`). What can't go on without them waits until they're saved (`Held`). Whether
    /// they're on disk.
    async fn write_checkpointed(&mut self, rows: Vec<Value>, held: Held) -> io::Result<bool> {
        self.commit(rows, held, false).await
    }

    async fn commit(&mut self, rows: Vec<Value>, held: Held, text: bool) -> io::Result<bool> {
        // A refusal or a later write for any other reason restores the full barrier.
        self.only_text = false;
        let streaming = text.then(|| self.progress.streaming_text());
        // (Once Stop or the next resident ended its wait, a start's save is kept as any other.)
        let held = if held == Held::Settling && self.waits.as_ref().is_some_and(Waits::ended) {
            Held::Kept
        } else {
            held
        };
        // (Each try waits itself: not once for every event meanwhile.)
        if held == Held::Kept && self.held_since.is_some() && self.save_at().is_some_and(|at| at > tokio::time::Instant::now()) {
            self.keep_unsaved(rows, Words::Partial);
            self.tell();
            return Ok(false);
        }
        // (With what streamed, in the turn's order: a new row takes its place in the conversation
        // as it's saved, and several may be new by now.)
        self.unsaved_since = None;
        self.keep_unsaved(rows, Words::Partial);
        let mut rows = std::mem::take(&mut self.unsaved);
        let mut saved = true;
        // (Once its wait has ended, a save its turn waits for is tried for `WRITE_TRY` more.)
        let mut last: Option<tokio::time::Instant> = None;
        let mut journaled = false;
        let written = rows.is_empty() || loop {
            let began = tokio::time::Instant::now();
            let trying = if self.child || self.waits.is_some() { rows.clone() } else { std::mem::take(&mut rows) };
            let busy = if self.waits.is_some() || self.child_end.is_some() { HELD_TRY } else { WRITE_TRY };
            // The idle row uses the same open writer for one final FULL commit.
            // The store closes it with checkpointing enabled.
            let batch = streaming.as_ref().unwrap_or(&self.progress);
            let skipped = if held == Held::Finished { self.skipped_notices.as_slice() } else { &[] };
            let result = self.store.write_turn_progress(&self.session, trying, batch, busy, skipped).await;
            let error = match result {
                Ok(written) => {
                    self.held_since = None;
                    break written;
                }
                Err(error) => error,
            };
            if !self.still_held(&error, began) {
                self.told.clear();
                return Err(error);
            }
            if self.child && held == Held::Finished && !journaled {
                match self.store.keep_child_end(&self.session, &rows).await {
                    Ok(()) => {
                        journaled = true;
                        if let Some(done) = self.child_end.take() {
                            let _ = done.send(Ok(()));
                        }
                    }
                    Err(error) => eprintln!("Kuvo could not keep the subagent's pending end: {error}"),
                }
            }
            match last {
                Some(until) if tokio::time::Instant::now() < until => {
                    held_again(HELD_TRY).await;
                    continue;
                }
                Some(_) => {}
                None if held != Held::Kept => self.held_again().await,
                None => {}
            }
            // (Once Stop or the next resident ends the wait, a save the turn waits for is tried a
            // moment more, as before it waited; and then not again: what's kept is tried again
            // with the next write.)
            let ended = self.waits.as_ref().is_some_and(Waits::ended);
            if ended && last.is_none() && matches!(held, Held::Saved | Held::Finished) {
                last = Some(tokio::time::Instant::now() + WRITE_TRY);
                continue;
            }
            if held == Held::Finished && ended {
                self.told.clear();
                return Err(error);
            }
            if held == Held::Kept || ended {
                self.unsaved = rows;
                self.unsaved_since = Some(tokio::time::Instant::now());
                saved = false;
                break true;
            }
        };
        if held == Held::Finished {
            self.progress.finish();
        }
        if written {
            if journaled {
                self.store.forget_child_end(&self.session).await;
            }
            self.tell();
            Ok(saved)
        } else {
            // (What wasn't written isn't told.)
            self.told.clear();
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "The coding-agent session has ended.",
            ))
        }
    }

    fn keep_unsaved(&mut self, rows: Vec<Value>, words: Words) {
        for row in rows {
            if !self.prior.is_empty() && row["id"].as_str().is_some_and(|id| self.pieces.divided(id)) {
                for piece in self.pieces.project(row) {
                    self.keep_row(piece, words);
                }
            } else {
                self.keep_row(row, words);
            }
        }
    }

    fn keep_row(&mut self, mut row: Value, words: Words) {
        // Replayed steps start empty. Build on the last whole version of
        // each row, including anything still waiting for its commit.
        if let Some(saved) = row["id"].as_str().and_then(|id| self.prior.get_mut(id)) {
            merge_replay(saved, &mut row, words);
            for told in &mut self.told {
                if let Told::StepEnded { step, row: shown } = told
                    && row["id"] == *step
                {
                    *shown = row.clone();
                }
            }
            if *saved == row {
                return;
            }
            *saved = row.clone();
        }
        self.stage_row(row);
    }

    fn stage_row(&mut self, row: Value) {
        match self.unsaved.iter_mut().find(|kept| kept["id"] == row["id"]) {
            Some(kept) => *kept = row,
            None => self.unsaved.push(row),
        }
    }

    /// Whether a change refused with `error` can be tried again: only another holds its
    /// database, not for `HELD_LIMIT` yet, and its turn is a subagent's or its own under way.
    fn still_held(&mut self, error: &io::Error, began: tokio::time::Instant) -> bool {
        (self.child || self.waits.is_some())
            && crate::session_store::database_held(error)
            && self.held_since.get_or_insert(began).elapsed() < HELD_LIMIT
    }

    /// What its agent saw, up to `last`, noted for its next turn. (It reads the transcript, so it
    /// waits out a held database as the saves do.)
    async fn note_seen(&mut self, last: &str, result: &TurnResult) -> io::Result<()> {
        let replay_from = (self.replay_from > 0).then(|| format!("{}{}", row_prefix(&self.turn), self.replay_from));
        loop {
            let began = tokio::time::Instant::now();
            let error = match self.store.note_seen(
                &self.session,
                &self.model.provider,
                &self.turn,
                last,
                result,
                replay_from.as_deref(),
                self.delivery,
            ).await {
                Ok(()) => {
                    self.held_since = None;
                    return Ok(());
                }
                Err(error) => error,
            };
            if !self.still_held(&error, began) {
                return Err(error);
            }
            self.held_again().await;
            // (Once Stop or the next resident ended the wait, it isn't tried again.)
            if self.waits.as_ref().is_some_and(Waits::ended) {
                return Err(error);
            }
        }
    }

    /// A moment before the next try, or less once Stop or the next resident ends the wait.
    async fn held_again(&self) {
        match &self.waits {
            Some(waits) => tokio::select! {
                () = held_again(HELD_AGAIN) => {}
                () = waits.stop.cancelled() => {}
                () = waits.making_way.cancelled() => {}
            },
            None => held_again(HELD_AGAIN).await,
        }
    }

    /// What was written, told (in the order it was written).
    fn tell(&mut self) {
        let told = std::mem::take(&mut self.told);
        if let Some(tell) = &self.tell {
            told.into_iter().for_each(|told| tell(told));
        }
    }

    fn id(&mut self) -> String {
        loop {
            self.next += 1;
            let id = format!("{}{}", row_prefix(&self.turn), self.next);
            if !self.prior.get(&id).is_some_and(|row| row["metadata"]["kuvo"]["splitFrom"].is_object()) {
                return id;
            }
        }
    }

    fn start_step(&mut self, model: Option<ModelRef>) -> usize {
        let index = self.steps.len();
        // A notice and an assistant step can occupy consecutive row
        // numbers, but a notice isn't an answer in the agent's replay.
        let mut id = self.id();
        while self.prior.get(&id).is_some_and(|row| row["type"] == "synthetic"
            && row["metadata"]["kuvo"]["notice"] == true
            && row["metadata"]["kuvo"]["nativeAttempt"] != true)
        {
            self.skipped_notices.push(id);
            id = self.id();
        }
        let created = saved_time(self.prior.get(&id), "created");
        let model = model.unwrap_or_else(|| self.model.clone());
        self.told.push(Told::StepStarted {
            step: id.clone(),
            agent: self.agent.clone(),
            model: self::model(&model),
            started: created,
        });
        self.steps.push(Step {
            id,
            split_from: None,
            model,
            created,
            completed: None,
            parts: Vec::new(),
            usage: None,
            finish: None,
            error: None,
        });
        self.current = Some(index);
        index
    }

    fn step(&mut self) -> usize {
        self.current.unwrap_or_else(|| self.start_step(None))
    }

    fn finish_step(
        &mut self,
        usage: Option<Usage>,
        finish: Option<String>,
        error: Option<TurnError>,
    ) -> Option<Value> {
        let index = self.current.take()?;
        let step = &mut self.steps[index];
        let completed = saved_time(self.prior.get(&step.id), "completed");
        step.completed = Some(completed);
        step.usage = usage;
        step.finish = finish;
        step.error = error;
        let prior = self.prior.get(&step.id);
        end_blocks(step, &mut self.told, completed, prior, self.bot);
        let row = step.render(&self.agent);
        self.told.push(Told::StepEnded {
            step: step.id.clone(),
            row: row.clone(),
        });
        Some(row)
    }

    fn text(&mut self, kind: TextKind, block: Option<String>, delta: &str) -> Value {
        let at = self.step();
        let step = &mut self.steps[at];
        let matched = match &block {
            Some(key) => step.block(kind, key),
            None => step.parts.len().checked_sub(1).filter(|&last| matches!(&step.parts[last],
                Part::Text { kind: other, block: None, .. } if kind == *other
            )),
        };
        let time = now();
        let prior = self.prior.get(&step.id);
        let index = matched.unwrap_or_else(|| {
            end_blocks(step, &mut self.told, time, prior, self.bot);
            let created = saved_text(prior, step.parts.len(), kind)
                .and_then(|part| part["time"]["created"].as_u64())
                .unwrap_or(time);
            step.parts.push(Part::Text {
                kind,
                block,
                text: String::new(),
                question: None,
                created,
                streamed: time,
                ended: None,
            });
            step.parts.len() - 1
        });
        let ordinal = ordinal(&step.parts, index);
        let Part::Text {
            text,
            streamed,
            ended,
            ..
        } = &mut step.parts[index]
        else {
            unreachable!("a block of words")
        };
        // (More to one of its agent's own blocks after another part: it's open again, and its
        // end says it whole again.)
        *ended = None;
        if matched.is_none() || std::mem::take(&mut self.retried) {
            self.told.push(Told::Block {
                step: step.id.clone(),
                kind,
                ordinal,
                change: Block::Started,
            });
        }
        let mut told = Some((turn_told::units(text), delta.to_owned()));
        if self.bot && kind == TextKind::Text {
            let shown = bot_note::so_far(text).into_owned();
            let whole = format!("{text}{delta}");
            // (Nothing, while its line may still begin with a mark.)
            told = bot_note::so_far(&whole)
                .strip_prefix(shown.as_str())
                .filter(|more| !more.is_empty())
                .map(|more| (turn_told::units(&shown), more.to_owned()));
        }
        if let Some((at, delta)) = told {
            self.told.push(Told::Block { step: step.id.clone(), kind, ordinal, change: Block::Delta { delta, at } });
        }
        text.push_str(delta);
        // While replaying a saved prefix, its old time still describes those words.
        // A genuinely new delta advances it normally.
        *streamed = saved_text(prior, index, kind)
            .filter(|part| {
                part["text"]
                    .as_str()
                    .is_some_and(|saved| saved.starts_with(text.as_str()))
            })
            .and_then(|part| part["time"]["streamed"].as_u64())
            .unwrap_or(time);
        step.render(&self.agent)
    }

    fn tool(
        &mut self,
        id: String,
        name: String,
        state: ToolState,
        metadata: &Map<String, Value>,
    ) -> Value {
        let (name, state) = as_run(name, state);
        if let Some(&(step, part)) = self.calls.get(&id) {
            let step = &mut self.steps[step];
            if let Part::Tool { body } = &mut step.parts[part] {
                let created = body["time"]["created"].as_u64().unwrap_or_else(now);
                let prior = saved_tool(self.prior.get(&step.id), &id, &name);
                let ran = body["time"]["ran"]
                    .as_u64()
                    .or_else(|| prior.and_then(|part| part["time"]["ran"].as_u64()));
                let before =
                    std::mem::replace(body, tool(&id, &name, state, metadata, created, ran, prior));
                keep_output(&before, body);
                let changes = turn_told::tool_changes(Some(&before), body);
                tell_tool(&mut self.told, &step.id, &id, changes);
            }
            return step.render(&self.agent);
        }
        let index = self.step();
        let step = &mut self.steps[index];
        let prior = self.prior.get(&step.id);
        end_blocks(step, &mut self.told, now(), prior, self.bot);
        self.calls.insert(id.clone(), (index, step.parts.len()));
        let prior = saved_tool(prior, &id, &name);
        let ran = prior.and_then(|part| part["time"]["ran"].as_u64());
        let body = tool(
            &id,
            &name,
            state,
            metadata,
            saved_time(prior, "created"),
            ran,
            prior,
        );
        tell_tool(
            &mut self.told,
            &step.id,
            &id,
            turn_told::tool_changes(None, &body),
        );
        step.parts.push(Part::Tool { body });
        step.render(&self.agent)
    }

    fn summary_created(&self) -> u64 {
        self.summary_started.unwrap_or_else(now)
    }

    /// Tools still running as the turn ends are stopped (`aborted`, when it was) or failed.
    fn stop_tools(&mut self, interrupted: bool) -> Vec<Value> {
        let (kind, message) = if interrupted {
            ("aborted", "Stopped.")
        } else {
            ("tool", "")
        };
        self.stop_tools_as(kind, message)
    }
    fn stop_tools_as(&mut self, kind: &str, message: &str) -> Vec<Value> {
        let mut touched = std::collections::BTreeSet::new();
        for &(step, part) in self.calls.values() {
            let Part::Tool { body } = &mut self.steps[step].parts[part] else {
                continue;
            };
            let state = &body["state"];
            let input = match state["status"].as_str() {
                Some("running") => state["input"].clone(),
                Some("streaming") => state["input"]
                    .as_str()
                    .and_then(|input| serde_json::from_str(input).ok())
                    .unwrap_or_else(|| json!({})),
                _ => continue,
            };
            let mut stopped = json!({
                "status":"error", "input":input, "error":{"type":kind,"message":message},
                "content": if message.is_empty() { json!([]) } else { json!([{"type":"text","text":message}]) },
            });
            if let Some(metadata) = state.get("metadata").filter(|value| value.is_object()) {
                stopped["metadata"] = metadata.clone();
            }
            body["state"] = stopped;
            body["time"]["completed"] = json!(now());
            let (call, state) = (body["id"].as_str().unwrap_or_default().to_owned(), body["state"].clone());
            let change = turn_told::Tool::Failed { name: body["name"].as_str().unwrap_or_default().to_owned(), state };
            tell_tool(&mut self.told, &self.steps[step].id, &call, vec![change]);
            touched.insert(step);
        }
        touched
            .into_iter()
            .map(|step| self.steps[step].render(&self.agent))
            .collect()
    }

    fn finish_compaction(&mut self, success: bool) -> Option<Value> {
        let mut row = self.compact.take()?;
        row["status"] = json!(if success { "completed" } else { "failed" });
        self.told.push(Told::Compaction(if success {
            Compaction::Ended
        } else {
            Compaction::Failed
        }));
        let prior = row["id"]
            .as_str()
            .and_then(|id| self.prior.get(id))
            .filter(|prior| prior["type"] == "compaction" && prior["status"] == row["status"]);
        row["time"]["completed"] = json!(saved_time(prior, "completed"));
        Some(row)
    }

    fn rows(&mut self, event: &TurnEvent) -> Vec<Value> {
        let rows = self.event_rows(event);
        if !rows.is_empty() && !matches!(event, TurnEvent::Notice(_)) {
            self.last_notice = None;
        }
        rows
    }

    fn compaction_row(&mut self) -> Value {
        let id = self.id();
        let created = saved_time(
            self.prior
                .get(&id)
                .filter(|row| row["type"] == "compaction"),
            "created",
        );
        let row = json!({
            "type":"compaction", "id":id, "reason":"auto",
            "status":"running", "time":{"created":created}
        });
        self.compact = Some(row.clone());
        self.told.push(Told::Compaction(Compaction::Started));
        row
    }

    fn event_rows(&mut self, event: &TurnEvent) -> Vec<Value> {
        match event {
            TurnEvent::StepStarted { model } => {
                let mut rows = self
                    .finish_step(None, None, None)
                    .into_iter()
                    .collect::<Vec<_>>();
                // A summary still under way as the model answers again: it's over, and it wasn't
                // said to have gone through, so it doesn't stay running.
                rows.extend(self.finish_compaction(false));
                self.just_compacted = false;
                let step = self.start_step(model.clone());
                rows.push(self.steps[step].render(&self.agent));
                rows
            }
            // (An empty piece opens nothing, as the reference ignores one.)
            TurnEvent::TextDelta { delta, .. } if delta.is_empty() => Vec::new(),
            TurnEvent::TextDelta { kind, block, delta } => {
                vec![self.text(*kind, block.clone(), delta)]
            }
            TurnEvent::TextSnapshot { kind, block, text } => {
                // A later step may already be open when the native read catches up.
                for (index, step) in self.steps.iter_mut().enumerate().rev() {
                    let Some(at) = step.block(*kind, block) else { continue };
                    let ordinal = ordinal(&step.parts, at);
                    let Part::Text { text: words, streamed, ended, .. } = &mut step.parts[at] else { unreachable!() };
                    if words == text { return Vec::new(); }
                    if self.current == Some(index) && let Some(rest) = text.strip_prefix(words.as_str()) {
                        return vec![self.text(*kind, Some(block.clone()), rest)];
                    }
                    words.clone_from(text);
                    *streamed = now();
                    *ended = Some(*streamed);
                    let shown = if self.bot && *kind == TextKind::Text {
                        bot_note::read_words(text).text.into_owned()
                    } else { text.clone() };
                    self.told.push(Told::Block {
                        step: step.id.clone(), kind: *kind, ordinal, change: Block::Ended { text: shown },
                    });
                    return vec![step.render(&self.agent)];
                }
                if text.is_empty() { Vec::new() } else { vec![self.text(*kind, Some(block.clone()), text)] }
            }
            TurnEvent::Questions { id, block, questions } => {
                let at = self.step();
                let matches_block = |part: &Part| matches!(part,
                    Part::Text { kind: TextKind::Text, block: Some(key), .. } if key == block);
                let existing = self.steps[at].parts.iter().find(|part| matches_block(part));
                let text = match existing {
                    Some(Part::Text { text, .. }) => text.as_str(),
                    _ => "",
                };
                let titles = questions.iter().map(|(title, _)| title.as_str()).collect::<Vec<_>>().join("\n\n");
                let full = questions.iter().map(|(title, options)| {
                    let mut words = title.clone();
                    for option in options {
                        words.push_str("\n- ");
                        words.push_str(option);
                    }
                    words
                }).collect::<Vec<_>>().join("\n\n");
                // Only the question belongs to the card. Preserve any separate commentary
                // before it and any citations added to this block afterwards.
                let (start, append) = if let Some(prefix) = text.trim_end().strip_suffix(&full) {
                    (prefix.len(), String::new())
                } else if let Some(prefix) = text.trim_end().strip_suffix(&titles) {
                    (prefix.len(), String::new())
                } else {
                    (text.len(), format!("{}{}", if text.is_empty() { "" } else { "\n\n" }, full))
                };
                if !append.is_empty() {
                    self.text(TextKind::Text, Some(block.clone()), &append);
                }
                let step = &mut self.steps[at];
                if let Some(Part::Text { question, .. }) = step.parts.iter_mut().find(|part| matches_block(part)) {
                    *question = Some((id.clone(), start));
                }
                vec![step.render(&self.agent)]
            }
            TurnEvent::Tool {
                id,
                name,
                state,
                metadata,
            } => vec![self.tool(id.clone(), name.clone(), state.clone(), metadata)],
            TurnEvent::StepEnded {
                usage,
                finish,
                error,
            } => {
                let step = self.current.map(|at| self.steps[at].id.as_str());
                let usage = self.bills.step(step, usage.as_ref());
                self.finish_step(usage, finish.clone(), error.clone())
                    .into_iter()
                    .collect()
            }
            // (A message's row is written apart: `apply`.)
            TurnEvent::StepBoundary | TurnEvent::Message { .. } | TurnEvent::CumulativeCost { .. } => Vec::new(),
            TurnEvent::PlanLimit(reading) => {
                self.limits.heard(&self.model.provider, reading);
                Vec::new()
            }
            TurnEvent::Cost(cost) => {
                self.bills.cost(*cost);
                Vec::new()
            }
            TurnEvent::ReplayGap => {
                let mut rows = Vec::new();
                self.end_replay(&mut rows, Words::Partial);
                rows.extend(self.event_rows(&TurnEvent::Notice(REPLAY_GAP_NOTICE.into())));
                rows
            }
            TurnEvent::Notice(text) => {
                // Said again with nothing since (each hook failing the same way): once is enough.
                if self.last_notice.as_deref() == Some(text.as_str()) {
                    return Vec::new();
                }
                let mut rows = self
                    .finish_step(None, None, None)
                    .into_iter()
                    .collect::<Vec<_>>();
                let id = self.id();
                let created = saved_time(
                    self.prior
                        .get(&id)
                        .filter(|row| row["type"] == "synthetic" && row["text"] == text.as_str()),
                    "created",
                );
                rows.push(json!({
                    "type":"synthetic", "id":id, "text":text, "time":{"created":created},
                    "metadata":{"kuvo":{"notice":true}}
                }));
                self.told.push(Told::Notice(text.clone()));
                self.last_notice = Some(text.clone());
                rows
            }
            TurnEvent::CompactionStarted => {
                // Said again while it runs, it's the same one.
                if self.compact.is_some() {
                    return Vec::new();
                }
                self.just_compacted = false;
                let mut rows = self
                    .finish_step(None, None, None)
                    .into_iter()
                    .collect::<Vec<_>>();
                rows.push(self.compaction_row());
                rows
            }
            TurnEvent::CompactionEnded { succeeded } => {
                let mut rows = Vec::new();
                // One told only once it's done gets its row then; a second word about the one
                // just ended is the same one.
                if self.compact.is_none() {
                    if self.just_compacted {
                        return rows;
                    }
                    rows.extend(self.finish_step(None, None, None));
                    self.compaction_row();
                }
                self.just_compacted = true;
                rows.extend(self.finish_compaction(*succeeded));
                rows
            }
            TurnEvent::Finished(result) => {
                let error = match &result.outcome {
                    Outcome::Failed(error) => Some(error.clone()),
                    _ => None,
                };
                let interrupted = matches!(
                    result.outcome,
                    Outcome::Interrupted | Outcome::AgentExited(_)
                );
                let mut rows = self
                    .finish_compaction(false)
                    .into_iter()
                    .collect::<Vec<_>>();
                rows.extend(self.finish_step(None, None, error));
                rows.extend(self.stop_tools(interrupted));
                self.end_replay(&mut rows, if matches!(result.outcome, Outcome::Succeeded) {
                    Words::Final
                } else {
                    Words::Partial
                });
                if self.summary {
                    let done = matches!(result.outcome, Outcome::Succeeded);
                    rows.push(json!({
                        "type":"compaction", "id":self.turn, "reason":self.summary_reason,
                        "status":if done { "completed" } else { "failed" },
                        "time":{"created":self.summary_created(), "completed":now()}
                    }));
                }
                let id = self.id();
                let at = saved_time(self.prior.get(&id), "created");
                let mut end = idle(id, at, result, &self.model);
                if matches!(result.outcome, Outcome::Interrupted)
                    && self.waits.as_ref().is_some_and(|waits| waits.superseded.load(std::sync::atomic::Ordering::SeqCst))
                {
                    end["reason"] = json!("superseded");
                } else if matches!(result.outcome, Outcome::Interrupted)
                    && let Some(reason) = self.waits.as_ref().and_then(|waits| waits.pause.get())
                {
                    // Same commit as the actual outcome. An intent alone never implies a cut.
                    end["metadata"]["kuvo"]["moveCut"] = json!({"turn":self.turn,"at":reason});
                }
                rows.push(end);
                rows
            }
            TurnEvent::Context { .. }
            | TurnEvent::ContextCleared
            | TurnEvent::RanOn(_)
            | TurnEvent::Titled(_)
            | TurnEvent::ReplayCaughtUp
            | TurnEvent::PromptStarted => Vec::new(),
            TurnEvent::Retrying(error) => {
                self.told.push(Told::Retrying(error.clone()));
                // (Its words going on after are said to start again: that's what ends the retry.)
                self.retried = true;
                Vec::new()
            }
        }
    }
}

/// A message whose agent couldn't start: it's in the conversation with the
/// turn that failed, as one whose agent broke at once. A recovered turn's
/// rows stay as they were shown, closed, before its end.
pub(crate) async fn record_failed_start(
    store: SessionStore,
    session: String,
    agent: String,
    input: &TurnInput,
    shown: Option<&Prompt>,
    note: Option<crate::inbox::RowDetails>,
    error: &io::Error,
    replay_from: u64,
) -> io::Result<()> {
    let mut projection = Projection::start_at(store, session, agent, input, shown, note, replay_from).await?;
    projection.abandon(error).await
}

/// A turn turned away before its agent was asked: written as failed with `error`.
pub(crate) async fn record_turned_away(
    store: SessionStore,
    session: String,
    agent: String,
    input: &TurnInput,
    shown: Option<&Prompt>,
    note: Option<crate::inbox::RowDetails>,
    error: TurnError,
) -> io::Result<()> {
    let mut projection = Projection::start(store, session, agent, input, shown, note).await?;
    projection
        .apply(&EventEnvelope {
            position: None,
            delivery: crate::session::Delivery::Live,
            event: TurnEvent::Finished(TurnResult {
                outcome: Outcome::Failed(error),
                took_prompt: false,
                missed: Vec::new(),
            }),
        })
        .await
}

/// A turn's end as failed with `error`, as one whose agent broke.
pub(crate) fn failed_for(provider: &str, error: &io::Error) -> TurnResult {
    TurnResult {
        outcome: Outcome::Failed(TurnError::starting(provider, error)),
        took_prompt: false,
        missed: vec![],
    }
}

async fn held_again(after: std::time::Duration) {
    use kuvo_os::timer_fires::{self, Timer};
    timer_fires::sleep_until(Timer::AgentTranscriptSave, tokio::time::Instant::now() + after).await;
}

fn row_prefix(turn: &str) -> String {
    format!("msg_{turn}_")
}

/// A text block has its position and kind within its saved step; a tool has its native ID.
fn saved_text(row: Option<&Value>, index: usize, kind: TextKind) -> Option<&Value> {
    let part = row?.get("content")?.get(index)?;
    let kind = match kind {
        TextKind::Text => "text",
        TextKind::Reasoning => "reasoning",
    };
    (part["type"] == kind).then_some(part)
}

fn saved_tool<'a>(row: Option<&'a Value>, id: &str, name: &str) -> Option<&'a Value> {
    // (A call_tool step still streaming was saved as the tool it ran, under the same server.)
    let through = name.strip_suffix(kuvo_store::own_tools::CALL).filter(|_| kuvo_store::own_tools::is(name, kuvo_store::own_tools::CALL));
    row?.get("content")?
        .as_array()?
        .iter()
        .find(|part| part["type"] == "tool" && part["id"] == id && (part["name"] == name
            || through.is_some_and(|server| part["name"].as_str().is_some_and(|saved| saved.starts_with(server)))))
}

fn tool_finished(part: &Value) -> bool {
    matches!(part["state"]["status"].as_str(), Some("completed" | "error"))
}

// Closing a step on Stop also stamps it completed. Only the agent can
// confirm a different answer, so carry that fact into the merge explicitly.
#[derive(Clone, Copy)]
enum Words {
    /// The native transcript supplied this whole part, even if an earlier
    /// resident had already closed the step after a stream gap.
    WholeBlock(usize),
    Partial,
    Live,
    Final,
}

/// A replay is evidence of progress, never of deletion. The saved parts
/// remain until the replay reaches them, including the rest of this step.
/// A tool's result and a step's completion belong to their original IDs.
fn merge_replay(saved: &Value, row: &mut Value, words: Words) {
    if saved["type"] != row["type"] {
        *row = saved.clone();
        return;
    }
    if saved["type"] != "assistant" {
        if !saved["time"]["completed"].is_null() {
            *row = saved.clone();
        }
        return;
    }
    if let (Some(before), Some(parts)) = (saved["content"].as_array(), row["content"].as_array_mut()) {
        for (index, old) in before.iter().enumerate() {
            let Some(part) = parts.get_mut(index) else {
                parts.push(old.clone());
                continue;
            };
            let advances = match old["type"].as_str() {
                Some("tool") => old["id"] == part["id"]
                    && !tool_finished(old)
                    && !(old["state"]["status"] == "running" && part["state"]["status"] == "streaming"),
                Some("text" | "reasoning") => old["text"].as_str().zip(part["text"].as_str())
                    .is_some_and(|(before, new)| {
                        if matches!(words, Words::WholeBlock(at) if at == index) { return true; }
                        if new.starts_with(before) {
                            return before.len() < new.len() || old["time"]["completed"].is_null();
                        }
                        // A draft can be reworded. A shorter prefix alone
                        // can still be the start of the same saved answer.
                        saved["time"]["completed"].is_null() && old["time"]["completed"].is_null()
                            && !new.is_empty() && match words {
                                Words::Partial | Words::WholeBlock(_) => false,
                                Words::Live => !before.starts_with(new),
                                Words::Final => true,
                            }
                    }),
                _ => false,
            };
            if old["type"] != part["type"] || !advances {
                *part = old.clone();
            } else if old["text"].is_string() && old["text"] == part["text"] {
                // The piece still has the same words even if the source
                // block grew past a saved split during replay.
                part["time"] = old["time"].clone();
            }
        }
    }
    if !saved["time"]["completed"].is_null() {
        let parts = row["content"].take();
        *row = saved.clone();
        row["content"] = parts;
    }
}

fn saved_time(row: Option<&Value>, kind: &str) -> u64 {
    row.and_then(|row| row["time"][kind].as_u64())
        .unwrap_or_else(now)
}

impl TurnWriter for Projection {
    fn apply<'a>(&'a mut self, event: &'a EventEnvelope) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let finished = matches!(event.event, TurnEvent::Finished(_));
            self.live = event.delivery == crate::session::Delivery::Live;
            if let TurnEvent::Message { id, read } = &event.event {
                return self.message(id, *read).await;
            }
            if let TurnEvent::CumulativeCost { counter, previous, total, bill } = &event.event {
                let header = self.store.read(&self.session).await?.ok_or(io::ErrorKind::NotFound)?;
                self.bills.reading(&self.model.provider, header.shared_fields(), counter, *previous, *total, *bill);
            }
            if self.breaks_again(&event.event) {
                let rows = self.finish_step(None, None, None).into_iter().collect();
                self.write(rows).await?;
            }
            if self.opens_output(&event.event) {
                self.read_by_now().await?;
            }
            if let (TurnEvent::Tool { state, .. }, Some(snapshots)) = (&event.event, &mut self.snapshots)
                && !matches!(state, ToolState::Streaming(_))
            {
                snapshots.tool_runs();
            }
            let accepted = match &event.event {
                TurnEvent::TextDelta { delta, .. } | TurnEvent::TextSnapshot { text: delta, .. } => !delta.is_empty(),
                TurnEvent::Tool { .. } | TurnEvent::PromptStarted => true,
                TurnEvent::Finished(result) => result.took_prompt || matches!(result.outcome, Outcome::Succeeded),
                _ => false,
            };
            // (An agent's start going well only says that the message was written to it.)
            if accepted && !std::mem::replace(&mut self.heard, true) {
                if self.delivery == PromptDelivery::Unsent {
                    self.delivery = PromptDelivery::Sent;
                }
                #[cfg(debug_assertions)]
                kuvo_store::test_stop::at("start-heard");
                // A staged start predates the native write. Save the actual
                // receipt before removing it, even before the first answer row.
                if self.delivery == PromptDelivery::Sent && !self.child && !self.summary && self.submission.as_ref()
                    .is_some_and(|start| start.sent.load(std::sync::atomic::Ordering::Acquire))
                {
                    self.store.confirm_start(&self.session, &self.model.provider, &self.turn).await?;
                }
                self.started(false).await;
                #[cfg(debug_assertions)]
                kuvo_store::test_stop::at("start-settled");
            }
            let mut ended = None;
            if let TurnEvent::Finished(result) = &event.event {
                if self.delivery == PromptDelivery::Unconfirmed {
                    self.store.unconfirmed_start(&self.session, &self.turn).await?;
                }
                ended = Some(self.finish_steers(result).await?);
            }
            let mut rows = self.rows(&event.event);
            if !self.prior.is_empty() {
                match &event.event {
                    TurnEvent::StepEnded { error: None, .. } => self.keep_unsaved(std::mem::take(&mut rows), Words::Final),
                    TurnEvent::TextSnapshot { kind, block, .. } if !rows.is_empty() => {
                        if let Some(at) = self.steps.iter().rev().find(|step| rows[0]["id"] == step.id)
                            .and_then(|step| step.block(*kind, block))
                        {
                            self.keep_unsaved(std::mem::take(&mut rows), Words::WholeBlock(at));
                        }
                    }
                    _ => {}
                }
            }
            let ended_at = finished.then(|| rows.last().and_then(|idle| idle["time"]["created"].as_u64())).flatten();
            let totals = if finished {
                let header = self.store.read(&self.session).await?.ok_or(io::ErrorKind::NotFound)?;
                let totals = self.bills.through(header.shared_fields());
                let idle = rows.last_mut().expect("a finished turn has an idle row");
                idle["metadata"]["kuvo"]["usageThrough"] = totals.clone();
                Some(totals)
            } else {
                None
            };
            if matches!(
                &event.event,
                TurnEvent::TextDelta { .. }
                    | TurnEvent::Tool { state: ToolState::Streaming(_), .. }
            ) {
                let text = self.live && matches!(event.event, TurnEvent::TextDelta { .. });
                self.stream(rows, text).await?;
                // Settled only once its row and what streamed are on disk. (Stop or an update
                // ending the wait leaves it unsettled: its message stays in its line.)
                if accepted && self.accepted_start.is_some()
                    && self.write_checkpointed(Vec::new(), Held::Settling).await?
                {
                    self.settle_start().await;
                }
                return Ok(());
            }
            if let Some(result) = &ended
                && !self.summary
                && !self.child
                && let Some(last) = rows.last().and_then(|row| row["id"].as_str())
            {
                // What was kept while its database was held, on disk before the cursor reads it.
                if self.held_since.is_some() {
                    self.write_saved(Vec::new()).await?;
                }
                // Keep native progress before the idle row becomes visible. A crash between
                // these writes leaves an absent cursor, which safely hands the history again.
                self.note_seen(last, result).await?;
                #[cfg(test)]
                cuts::at("cursor");
            }
            let held = if finished {
                Held::Finished
            } else if accepted && self.accepted_start.is_some() {
                Held::Settling
            } else {
                Held::Kept
            };
            let saved = self.write_checkpointed(rows, held).await?;
            #[cfg(test)]
            if finished { cuts::at("idle"); }
            self.update_header(&event.event, totals, ended_at).await?;
            #[cfg(test)]
            if finished { cuts::at("header"); }
            if accepted && saved {
                self.settle_start().await;
            }
            if finished && self.delivery != PromptDelivery::Unconfirmed {
                self.started(true).await;
            }
            self.leave_recorded().await;
            if matches!(&event.event, TurnEvent::Tool { .. }) {
                self.keep_files_meanwhile();
            }
            // Shown ended now; what the turn changed is kept for Undo (Git, as slow as it is)
            // before the conversation takes its next message or an Undo, which wait for this.
            if finished
                && let Some(snapshots) = self.snapshots.take()
                && let Err(error) = snapshots.finish(&self.store, &self.session).await
            {
                eprintln!("Kuvo could not finish the repository snapshot: {error}");
            }
            Ok(())
        })
    }

    fn abandon<'a>(&'a mut self, error: &'a io::Error) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            self.ended_by_agent = false;
            self.apply(&EventEnvelope {
                position: None,
                delivery: crate::session::Delivery::Live,
                event: TurnEvent::Finished(failed_for(&self.model.provider, error)),
            }).await
        })
    }

    fn stopped(&mut self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            self.ended_by_agent = false;
            self.apply(&EventEnvelope {
                position: None,
                delivery: crate::session::Delivery::Live,
                event: TurnEvent::Finished(TurnResult {
                    outcome: Outcome::Interrupted,
                    took_prompt: false,
                    missed: Vec::new(),
                }),
            })
            .await
        })
    }
}

/// The messages its agent takes while the turn goes on. Each one's row is written here and nowhere
/// else while it does, in the order of what the agent says: where it read the message, so what it
/// had begun before stays above.
impl Projection {
    async fn message(&mut self, id: &str, read: MessageRead) -> io::Result<()> {
        // (The turn's own message is in the conversation as it starts.)
        if id == self.turn || self.read.contains(id) {
            return Ok(());
        }
        match read {
            MessageRead::ReplayStart => {
                // The new native turn can already have saved output of its own. Reuse those
                // step IDs, keeping everything before the message (or all rows if still queued).
                if !self.prior.is_empty() {
                    let open = self.store.open_turn_for(&self.session, &self.turn).await?
                        .ok_or_else(|| io::Error::other("The turn to resume has ended."))?;
                    for row in open.rows.iter().take_while(|row| row["id"] != id) {
                        if let Some(step) = row["id"].as_str()
                            && let Some(index) = self.index(step)
                        {
                            self.next = self.next.max(index);
                            self.prior.remove(step);
                        }
                    }
                }
                self.record_read(vec![id.to_owned()]).await
            }
            MessageRead::Now => self.record_read(vec![id.to_owned()]).await,
            MessageRead::Later => {
                self.later.insert(id.to_owned());
                Ok(())
            }
            MessageRead::AfterStep => {
                self.later.remove(id);
                if !self.unread.iter().any(|unread| unread.id == id) {
                    let next_under_way = self.current.is_none_or(|step| self.ends_in_tools(step))
                        && !self.steps.last().is_some_and(runs_a_tool);
                    let step = self.steps.len().saturating_sub(1);
                    let parts = self.steps.last().map_or(&[][..], |step| &step.parts);
                    let at = match parts.last() {
                        Some(Part::Text { kind: TextKind::Text, text, .. }) => (step, parts.len() - 1, text.len()),
                        _ => (step, parts.len(), 0),
                    };
                    self.unread.push(Unread { id: id.to_owned(), next_under_way, at });
                    self.keep_files_meanwhile();
                }
                Ok(())
            }
            MessageRead::NextTurn => {
                self.kept.push(id.to_owned());
                Ok(())
            }
        }
    }

    /// Its last part is a tool, and none of its tools runs: the model has what they said, and
    /// what comes next is another step, said to be one or not.
    fn ends_in_tools(&self, step: usize) -> bool {
        let step = &self.steps[step];
        matches!(step.parts.last(), Some(Part::Tool { .. })) && !runs_a_tool(step)
    }

    /// Whether `event` begins a part of its own, rather than going on with one.
    fn opens_part(&self, event: &TurnEvent) -> bool {
        match event {
            TurnEvent::TextDelta { kind, block, delta } => {
                let parts = self.current.map_or(&[][..], |step| &self.steps[step].parts);
                let goes_on = |part: &Part| matches!(part, Part::Text { kind: other, block: key, .. } if kind == other && key == block);
                !delta.is_empty()
                    && !match block {
                        Some(_) => parts.iter().any(goes_on),
                        None => parts.last().is_some_and(goes_on),
                    }
            }
            TurnEvent::Tool { id, .. } => !self.calls.contains_key(id),
            _ => false,
        }
    }

    /// Whether `event` is the first of another step: it says so, or it comes after the last one's
    /// tools, or thinks anew after what it said.
    fn opens_output(&self, event: &TurnEvent) -> bool {
        let thinks = matches!(event, TurnEvent::TextDelta { kind: TextKind::Reasoning, .. });
        matches!(event, TurnEvent::StepStarted { .. })
            || self.opens_part(event) && self.current.is_none_or(|step| {
                self.ends_in_tools(step)
                    || thinks && matches!(self.steps[step].parts.last(), Some(Part::Text { kind: TextKind::Text, .. }))
            })
    }

    /// Whether a replay comes to where a message was read, its step as whole as it was then.
    fn breaks_again(&self, event: &TurnEvent) -> bool {
        self.current.is_some_and(|step| {
            let step = &self.steps[step];
            self.breaks.contains(&step.id)
                && !self.pieces.divided(&step.id)
                && self.opens_part(event)
                && self.prior.get(&step.id)
                    .and_then(|row| row["content"].as_array())
                    .is_some_and(|content| step.parts.len() >= content.len())
        })
    }

    /// The step after the one a message was taken in begins: it was read before it.
    async fn read_by_now(&mut self) -> io::Result<()> {
        let mut read = Vec::new();
        self.unread.retain_mut(|unread| {
            if std::mem::take(&mut unread.next_under_way) {
                return true;
            }
            read.push(unread.id.clone());
            false
        });
        if read.is_empty() {
            return Ok(());
        }
        self.record_read(read).await?;
        self.keep_files_meanwhile();
        Ok(())
    }

    /// The step before is over, and what was read stands after it. One no longer in the line is
    /// in the conversation already (said twice, or a replay).
    async fn record_read(&mut self, mut ids: Vec<String>) -> io::Result<()> {
        // (One sent before it that gives no sign of its own was read before it.)
        let line = self.handed_over(|_| true).await?;
        let last = line.iter().rposition(|input| ids.contains(&input.id)).unwrap_or(0);
        ids.extend(line[..last.min(line.len())].iter()
            .filter(|input| !ids.contains(&input.id) && self.unread.iter().any(|unread| unread.id == input.id))
            .map(|input| input.id.clone()).collect::<Vec<_>>());
        self.unread.retain(|unread| !ids.contains(&unread.id));
        self.later.retain(|id| !ids.contains(id));
        self.read.extend(ids.iter().cloned());
        let read = self.handed_over(|input| ids.contains(&input.id)).await?;
        let sure = self.live && !self.steps.iter().any(runs_a_tool);
        self.keep_files(&read, sure).await;
        let mut rows: Vec<Value> = self.finish_step(None, None, None).into_iter().collect();
        for input in read {
            let row = input.row();
            self.recorded.push((input.id, row.clone(), crate::inbox::Left::Accepted(self.model.provider.clone())));
            rows.push(row);
        }
        if self.child && let Err(error) = self.store.child_read(&self.session, &ids).await {
            eprintln!("Kuvo could not note what a subagent read in {}: {error}", self.session);
        }
        self.last_notice = None;
        self.write_checkpointed(rows, Held::Settling).await?;
        self.leave_recorded().await;
        Ok(())
    }

    /// The files as they are where these messages stand, for Undo.
    async fn keep_files(&mut self, messages: &[crate::inbox::Input], sure: bool) {
        let Some(snapshots) = &mut self.snapshots else { return };
        let messages = messages.iter().filter(|input| input.synthetic.is_none()).map(|input| input.id.clone()).collect();
        if let Err(error) = snapshots.read(&self.store, &self.session, messages, sure).await {
            eprintln!("Kuvo could not note the repository snapshot: {error}");
        }
    }

    #[cfg(test)]
    pub(crate) async fn files_kept_ahead(&self) {
        self.snapshots.as_ref().expect("a repository").kept_ahead().await;
    }

    /// A message waits to be read, and nothing its agent runs changes files now: what they are is
    /// kept ahead of the read, whose sign can be the next tool, already changing them.
    fn keep_files_meanwhile(&mut self) {
        if self.live && !self.unread.is_empty() && !self.steps.iter().any(runs_a_tool)
            && let Some(snapshots) = &mut self.snapshots
        {
            snapshots.message_waits(&self.store);
        }
    }

    async fn handed_over(&self, wanted: impl Fn(&crate::inbox::Input) -> bool) -> io::Result<Vec<crate::inbox::Input>> {
        let line = self.store.line(&self.session).await?.unwrap_or_default();
        Ok(line.into_iter()
            .filter(|input| input.steer_receipt.is_some() && wanted(input)
                && !self.recorded.iter().any(|(id, ..)| *id == input.id))
            .collect())
    }

    /// Where the message `unread` stands if its agent answered it without a sign that it read it:
    /// the part of the last step, and how far into it. Its answer can only come after what it was
    /// saying as it took it, in the same block of words or one below. So the message goes above the
    /// sentence it was in, whole, and above all it said since. None where it said nothing since:
    /// then it answered nothing. One taken between two steps goes above all of the next.
    fn before_an_answer(&self, unread: &Unread) -> Option<(usize, usize)> {
        let (step, part, length) = unread.at;
        let last = self.steps.last()?;
        let parts = &last.parts;
        let (part, length) = if step + 1 == self.steps.len() { (part, length) } else { (0, 0) };
        let says = |part: &Part, from: usize| matches!(part, Part::Text { kind: TextKind::Text, text, .. } if !text[from..].trim().is_empty());
        let below = parts.iter().skip(part + 1).any(|part| says(part, 0));
        let place = match parts.get(part)? {
            // (An agent that names its blocks begins another to answer.)
            Part::Text { block: Some(_), .. } if length > 0 => below.then_some((part + 1, 0)),
            Part::Text { kind: TextKind::Text, text, .. } if below || says(&parts[part], length) => Some((part, sentence_start(text, length))),
            _ => below.then_some((part, 0)),
        }?;
        // A cut replay can still be in an earlier step. A split here
        // would take the ID of the next saved step.
        if self.prior.keys().any(|id| self.index(id).is_some_and(|i| i > self.next)) {
            return None;
        }
        if let Some(saved) = self.prior.get(&last.id) {
            let content = saved["content"].as_array()?;
            let (part, from) = place;
            if part > content.len() {
                return None;
            }
            if from > 0 {
                let Part::Text { text, .. } = parts.get(part)? else { return None };
                if !content.get(part)?["text"].as_str()?.starts_with(&text[..from]) {
                    return None;
                }
            }
        }
        Some(place)
    }

    /// The last step ends before `(part, from)`, and what it did from there on is a step of its own,
    /// the last one now. The row of the one before.
    fn split_step(&mut self, part: usize, from: usize, origin: pieces::Start) -> Value {
        let id = self.id();
        let at = self.steps.len() - 1;
        // Move the saved parts at the same boundary as the live ones. The
        // answer may include results the replay hasn't reached. Completion
        // and usage belong to the original step alone.
        if let Some(saved) = self.prior.get_mut(&self.steps[at].id) {
            let parts = saved["content"].as_array_mut().expect("checked in before_an_answer");
            let tail = pieces::split(parts, part, from).expect("checked the split point");
            // The shortened original must be written even if replay
            // adds nothing else to it. Both halves go in one commit.
            let prefix = saved.clone();
            self.stage_row(prefix);
            self.prior.insert(id.clone(), json!({"type":"assistant","id":id,"content":tail}));
        }
        let step = &mut self.steps[at];
        let mut rest = step.parts.split_off(part);
        if from > 0 && let Some(Part::Text { kind, block, text, created, streamed, ended, .. }) = rest.first_mut() {
            let after = text.split_off(from);
            let before = std::mem::replace(text, after).trim_end().to_owned();
            step.parts.push(Part::Text {
                kind: *kind, block: block.clone(), text: before, question: None,
                created: *created, streamed: *streamed, ended: *ended,
            });
        }
        let (model, created, completed, finish) = (step.model.clone(), step.created, step.completed, step.finish.clone());
        for (step, index) in self.calls.values_mut().filter(|(step, index)| *step == at && *index >= part) {
            (*step, *index) = (at + 1, *index - part);
        }
        let under_way = self.current.is_some();
        // (One that ended already keeps what it used: that's counted.)
        let row = self.finish_step(None, None, None).unwrap_or_else(|| self.steps[at].render(&self.agent));
        self.steps.push(Step { id, split_from: Some(origin), model, created, completed, parts: rest, finish, usage: None, error: None });
        self.current = under_way.then_some(at + 1);
        row
    }

    /// The messages it may have answered (`before_an_answer`) stand above that, and so do those
    /// sent before them: messages keep the order they were sent in. `left` are all that are left,
    /// in that order. The rest of them.
    async fn stand_before_answers(&mut self, left: Vec<crate::inbox::Input>, unread: &[Unread], result: &TurnResult) -> io::Result<Vec<crate::inbox::Input>> {
        let mut places: BTreeMap<(usize, usize), Vec<crate::inbox::Input>> = BTreeMap::new();
        let mut rest = Vec::new();
        let mut next: Option<(usize, usize)> = None;
        for input in left.into_iter().rev() {
            let own = unread.iter().find(|unread| unread.id == input.id && !result.missed.contains(&unread.id))
                .and_then(|unread| self.before_an_answer(unread));
            next = own.into_iter().chain(next).min();
            match next {
                Some(at) => places.entry(at).or_default().insert(0, input),
                None => rest.insert(0, input),
            }
        }
        if places.is_empty() { return Ok(rest); }
        let source = self.steps.last().expect("answer has a step").id.clone();
        // Stage each piece in order. The next cut shortens the suffix of
        // this one, so no suffix can be published until all cuts are known.
        let first_piece = self.steps.len();
        let mut last = (0, 0);
        for (at, messages) in places {
            let part = at.0 - last.0;
            let from = if part == 0 { at.1 - last.1 } else { at.1 };
            last = at;
            let changed_since = self.steps.last().is_some_and(|step| step.parts.iter().skip(part).any(|part| matches!(part, Part::Tool { .. })));
            self.keep_files(&messages, self.live && !changed_since).await;
            let origin = pieces::Start { step: source.clone(), part: at.0, byte: at.1 };
            let row = self.split_step(part, from, origin);
            self.keep_row(row, Words::Partial);
            for input in messages {
                let row = self.steer_row(input, result);
                self.keep_row(row, Words::Partial);
            }
        }
        let tail = self.steps.last().expect("just split").render(&self.agent);
        self.write_saved(vec![tail]).await?;
        #[cfg(test)]
        cuts::at("split");
        self.leave_recorded().await;
        #[cfg(test)]
        cuts::at("line");
        // Tell the continuations only after the messages above them.
        for piece in &self.steps[first_piece..] {
            self.told.push(Told::StepStarted {
                step: piece.id.clone(), agent: self.agent.clone(), model: model(&piece.model), started: piece.created,
            });
            if piece.completed.is_some() {
                self.told.push(Told::StepEnded { step: piece.id.clone(), row: piece.render(&self.agent) });
            }
        }
        Ok(rest)
    }

    fn steer_row(&mut self, input: crate::inbox::Input, result: &TurnResult) -> Value {
        use crate::inbox::Left;
        let row = input.row();
        let how = if result.missed.contains(&input.id) {
            Left::Refused
        } else {
            Left::Accepted(self.model.provider.clone())
        };
        self.recorded.push((input.id, row.clone(), how));
        row
    }

    /// The messages its agent took and that are still in line as its turn ends. Taken isn't read:
    /// one it names once it reads it, and hasn't, it missed, and its next turn is told it. One it
    /// says nothing of but has a receipt for is checked with the agent
    /// (`Service::reconcile_steers`), and the message stays in line until it has answered. What
    /// the agent keeps for its next turn needs no further delivery. The result, with all it missed.
    async fn finish_steers(&mut self, result: &TurnResult) -> io::Result<TurnResult> {
        let mut result = result.clone();
        let unread = std::mem::take(&mut self.unread);
        let later = std::mem::take(&mut self.later);
        let left = self.handed_over(|input| {
            input.steer_receipt.as_ref().is_some_and(|receipt| receipt.taken && receipt.under_way)
                || unread.iter().any(|unread| unread.id == input.id) || later.contains(&input.id)
                || self.kept.contains(&input.id) || result.missed.contains(&input.id)
        }).await?;
        let (mut stands, mut asked, mut answered) = (Vec::new(), Vec::new(), false);
        for input in left.into_iter().rev() {
            let waits = unread.iter().find(|unread| unread.id == input.id);
            // (What it answered it read, and so all it got before that.)
            answered |= waits.is_some_and(|unread| self.before_an_answer(unread).is_some());
            let already = input.steer_receipt.as_ref().is_some_and(|receipt| receipt.missed);
            if !result.missed.contains(&input.id) && !self.kept.contains(&input.id) {
                if already || later.contains(&input.id) || self.child {
                    result.missed.push(input.id.clone());
                } else if waits.is_none() && input.steer_receipt.as_ref().is_some_and(|saved| !saved.receipt.thread.is_empty()) {
                    // No read event reached us. Even a successful turn doesn't prove the
                    // agent read this message. Its native receipt can still tell us.
                    asked.push(input.id);
                    continue;
                } else if !answered && !(self.ended_by_agent && match waits {
                    Some(_) => matches!(result.outcome, Outcome::Succeeded),
                    None => !self.recovered,
                }) {
                    asked.push(input.id);
                    continue;
                }
            }
            stands.insert(0, input);
        }
        let missed: Vec<_> = stands.iter().map(|input| input.id.clone()).filter(|id| result.missed.contains(id)).collect();
        if !missed.is_empty() || !asked.is_empty() {
            self.store.steers_ended(&self.session, missed, asked).await?;
        }
        #[cfg(test)]
        cuts::at("missed");
        let stands = self.stand_before_answers(stands, &unread, &result).await?;
        if !stands.is_empty() {
            self.keep_files(&stands, self.live).await;
            let rows = stands.into_iter().map(|input| self.steer_row(input, &result)).collect();
            // (On disk before the cursor of what the agent saw looks for them.)
            self.write_saved(rows).await?;
            self.leave_recorded().await;
        }
        self.kept.clear();
        Ok(result)
    }

    /// What was read leaves the line once its row is on disk. (A stop between the two leaves it
    /// in both, and the next resident takes it out of the line by its row.)
    async fn leave_recorded(&mut self) {
        if !self.unsaved.is_empty() && self.recorded.iter().any(|(id, ..)| self.unsaved.iter().any(|row| row["id"] == id.as_str())) {
            return;
        }
        for (id, row, how) in std::mem::take(&mut self.recorded) {
            if let Err(error) = self.store.leave_line(&self.session, &id, row.clone(), how.clone()).await {
                eprintln!("Kuvo could not take a message out of the line in {}: {error}", self.session);
                // (Tried again with what's written next.)
                self.recorded.push((id, row, how));
            }
        }
    }
}

/// Where the sentence `text` was in as it was `at` long starts; or, with that sentence over, where
/// the next one does. Never within a code block, a table, a list's item or a pair of marks.
fn sentence_start(text: &str, at: usize) -> usize {
    let skip = |from: usize| from + text[from..].len() - text[from..].trim_start().len();
    let ends = |words: &str| words.trim_end().trim_end_matches(['"', '\'', ')', ']', '*', '_', '”', '’', '»'])
        .ends_with(['.', '!', '?', '…', '。', '！', '？']);
    let (mut start, mut line_start, mut fenced, mut before) = (0, 0, false, "");
    for line in text.split_inclusive('\n') {
        if line_start > at {
            break;
        }
        let words = line.trim();
        let fence = words.starts_with("```") || words.starts_with("~~~");
        let item = words.starts_with(['-', '*', '+', '>', '#', '|'])
            || words.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(['.', ')']) && words.starts_with(|c: char| c.is_ascii_digit());
        if !fenced {
            let in_table = words.starts_with('|') && before.starts_with('|');
            if before.is_empty() || !in_table && (fence || item || ends(before)) {
                start = line_start;
            }
            if !fence && !item {
                for (index, sign) in line.char_indices().filter(|(_, sign)| ".!?…。！？".contains(*sign)) {
                    let mut end = line_start + index + sign.len_utf8();
                    end += text[end..].len() - text[end..].trim_start_matches(['"', '\'', ')', ']', '*', '_', '”', '’', '»']).len();
                    let next = text[end..].chars().next();
                    let over = next.is_none_or(char::is_whitespace)
                        || "。！？".contains(sign)
                        || end == at && next.is_some_and(|next| !next.is_lowercase() && !next.is_ascii_digit());
                    let sentence = &text[line_start..end.max(line_start)];
                    if end <= at && over && sentence.matches("**").count() % 2 == 0 && sentence.matches('`').count() % 2 == 0 {
                        start = start.max(skip(end));
                    }
                }
            }
        }
        fenced ^= fence;
        before = words;
        line_start += line.len();
    }
    // (A paragraph that ended right there.)
    let blank = &text[at..skip(at)];
    if !fenced && blank.matches('\n').count() > 1 {
        start = skip(at);
    }
    start
}

fn runs_a_tool(step: &Step) -> bool {
    step.parts.iter().any(|part| matches!(part,
        Part::Tool { body } if matches!(body["state"]["status"].as_str(), Some("running" | "streaming"))))
}

impl Projection {
    /// The end of an attempt comes after *all* its saved rows, even if
    /// replay stopped before reaching the last of them. Close only work
    /// still open in the combined history, in the same write as the end.
    fn end_replay(&mut self, rows: &mut Vec<Value>, words: Words) {
        if self.prior.is_empty() {
            return;
        }
        self.keep_unsaved(std::mem::take(rows), words);
        let prior = std::mem::take(&mut self.prior);
        self.next = self.next.max(prior.keys().filter_map(|id| self.index(id)).max().unwrap_or(0));
        *rows = close_rows(&mut prior.into_values().collect::<Vec<_>>());
    }

    fn index(&self, id: &str) -> Option<u64> {
        id.strip_prefix(&row_prefix(&self.turn))?.parse().ok()
    }

}

impl Projection {
    async fn update_header(&mut self, event: &TurnEvent, totals: Option<Value>, ended: Option<u64>) -> io::Result<()> {
        if let TurnEvent::Titled(title) = event {
            if !title.trim().is_empty() && self.store.finish_title(&self.session, title.clone()).await? {
                self.told.push(Told::Renamed(title.clone()));
                self.tell();
            }
            return Ok(());
        }
        if !matches!(
            event,
            TurnEvent::Context { .. }
                | TurnEvent::ContextCleared
                | TurnEvent::RanOn(_)
                | TurnEvent::Finished(_)
        ) {
            return Ok(());
        }
        let event = event.clone();
        let model = model(&self.model);
        let summary = self.summary;
        let listed = if matches!(event, TurnEvent::Finished(_)) {
            self.store.take_listed_window(&self.session)
        } else {
            None
        };
        let (tell, told) = std::sync::mpsc::channel();
        let kept = self
            .store
            .change_header(&self.session, move |header| match event {
                TurnEvent::Context { used, window } => {
                    if let Some(window) = window.filter(|&window| window > 0 && window < (1 << 53))
                    {
                        header.insert("contextWindow".into(), json!(window));
                    }
                    let window = header.get("contextWindow").cloned();
                    let context = object(header, "context");
                    if let Some(used) = used.filter(|&used| used < (1 << 53)) {
                        context.insert("used".into(), json!(used));
                    }
                    if let Some(window) = window {
                        context.insert("window".into(), window);
                    }
                    header.insert("contextModel".into(), model);
                }
                TurnEvent::ContextCleared => {
                    header.remove("context");
                }
                TurnEvent::RanOn(name) if !name.trim().is_empty() => {
                    let kuvo = object(object(header, "metadata"), "kuvo");
                    if kuvo.insert("ranOn".into(), json!(name)) != Some(json!(name)) {
                        let _ = tell.send(Told::Metadata);
                    }
                }
                TurnEvent::Finished(result) => {
                    if let Some(hint) = listed {
                        hint.apply(header);
                    }
                    let outcome = match result.outcome {
                        Outcome::Succeeded => "succeeded",
                        Outcome::Failed(_) => "failed",
                        Outcome::Interrupted | Outcome::AgentExited(_) => "interrupted",
                    };
                    // (A summary is no turn of its work: how the conversation ended stays.)
                    if !summary {
                        header.insert("outcome".into(), json!(outcome));
                        // (What a failed one stopped on, in the same write: its row says both at once.)
                        match &result.outcome {
                            Outcome::Failed(error) => {
                                let limit = kuvo_protocol::usage_limit::scope(&reason(error)).is_some();
                                header.insert("stoppedOn".into(), json!(if limit { "limit" } else { "error" }));
                            }
                            _ => { header.remove("stoppedOn"); }
                        }
                    }
                    let time = object(header, "time");
                    let at = now();
                    for key in ["activity", "updated"] {
                        time.insert(key.into(), json!(at));
                    }
                    // (Its end is its row's, the one the queue and the news go by, not this write's.)
                    time.insert("idle".into(), json!(ended.unwrap_or(at)));
                    let totals = totals.expect("a finished turn has a usage checkpoint");
                    Bills::install(header, &totals);
                    let _ = tell.send(Told::Usage {
                        cost: header["cost"].clone(),
                        tokens: header["tokens"].clone(),
                    });
                }
                _ => {}
            })
            .await?;
        if kept {
            self.told.extend(told.try_iter());
        }
        self.tell();
        if kept {
            Ok(())
        } else {
            Err(io::ErrorKind::NotFound.into())
        }
    }
}

fn object<'a>(fields: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let entry = fields.entry(key.to_owned()).or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    entry.as_object_mut().expect("ensured an object")
}

struct Step {
    id: String,
    split_from: Option<pieces::Start>,
    model: ModelRef,
    created: u64,
    completed: Option<u64>,
    parts: Vec<Part>,
    finish: Option<String>,
    usage: Option<Usage>,
    error: Option<TurnError>,
}

impl Step {
    fn block(&self, kind: TextKind, key: &str) -> Option<usize> {
        self.parts.iter().position(|part| matches!(part,
            Part::Text { kind: other, block: Some(other_key), .. } if kind == *other && key == other_key
        ))
    }

    fn render(&self, agent: &str) -> Value {
        let mut body = json!({
            "type":"assistant", "id":self.id, "agent":agent, "model":model(&self.model),
            "time":{"created":self.created}, "content":self.parts.iter().map(Part::render).collect::<Vec<_>>()
        });
        if let Some(start) = &self.split_from {
            body["metadata"] = json!({"kuvo":{"splitFrom":start}});
        }
        if let Some(completed) = self.completed {
            body["time"]["completed"] = json!(completed);
        }
        if let Some(finish) = &self.finish {
            body["finish"] = json!(finish);
        }
        if let Some(usage) = &self.usage {
            body["tokens"] = json!({
                "input":usage.input, "output":usage.output, "reasoning":usage.reasoning,
                "cache":{"read":usage.cache_read, "write":usage.cache_write}
            });
            if let Some(cost) = usage.cost {
                body["cost"] = json!(cost);
            }
        }
        if let Some(error) = &self.error {
            body["error"] = reason(error);
        }
        body
    }
}

enum Part {
    Text {
        kind: TextKind,
        block: Option<String>,
        text: String,
        question: Option<(String, usize)>,
        created: u64,
        streamed: u64,
        /// When it ended (`None` while it's still being written); thinking says it as its
        /// `time.completed`.
        ended: Option<u64>,
    },
    Tool {
        body: Value,
    },
}

/// The words and thinking still open in `step` end, `at`: another part follows them, or the
/// step ends.
fn end_blocks(step: &mut Step, told: &mut Vec<Told>, at: u64, prior: Option<&Value>, bot: bool) {
    for index in 0..step.parts.len() {
        let ordinal = ordinal(&step.parts, index);
        if let Part::Text {
            kind, text, ended, ..
        } = &mut step.parts[index]
            && ended.is_none()
        {
            *ended = Some(
                saved_text(prior, index, *kind)
                    .filter(|part| part["text"] == text.as_str())
                    .and_then(|part| part["time"]["completed"].as_u64())
                    .unwrap_or(at),
            );
            told.push(Told::Block {
                step: step.id.clone(),
                kind: *kind,
                ordinal,
                change: Block::Ended {
                    text: match bot && *kind == TextKind::Text {
                        true => bot_note::read_words(text).text.into_owned(),
                        false => text.clone(),
                    },
                },
            });
        }
    }
}

/// Which of its kind the text part at `index` is, as clients count them.
fn ordinal(parts: &[Part], index: usize) -> usize {
    let Part::Text { kind, .. } = &parts[index] else { return 0 };
    parts[..index]
        .iter()
        .filter(|part| matches!(part, Part::Text { kind: other, .. } if other == kind))
        .count()
}

fn tell_tool(told: &mut Vec<Told>, step: &str, id: &str, changes: Vec<turn_told::Tool>) {
    told.extend(changes.into_iter().map(|change| Told::Tool {
        step: step.to_owned(),
        id: id.to_owned(),
        change,
    }));
}

impl Part {
    fn render(&self) -> Value {
        match self {
            Self::Text {
                kind,
                text,
                question,
                created,
                streamed,
                ended,
                ..
            } => {
                let mut part = json!({
                    "type":match kind { TextKind::Text => "text", TextKind::Reasoning => "reasoning" },
                    "text":text, "time":{"created":created,"streamed":streamed}
                });
                if let Some((id, start)) = question {
                    part["questionID"] = json!(id);
                    part["questionStart"] = json!(start);
                }
                if let (TextKind::Reasoning, Some(ended)) = (kind, ended) {
                    part["time"]["completed"] = json!(ended);
                }
                part
            }
            Self::Tool { body } => body.clone(),
        }
    }
}

pub(crate) fn user(prompt: &Prompt) -> Value {
    let mut body = json!({
        "type":if prompt.synthetic { "synthetic" } else { "user" },
        "id": prompt.id, "text": prompt.text, "time":{"created":now()}
    });
    if !prompt.files.is_empty() {
        body["files"] = json!(
            prompt
                .files
                .iter()
                .map(|file| {
                    let mut item = json!({"mime":file.mime});
                    if let Some(name) = &file.name {
                        item["name"] = json!(name);
                    }
                    if let Some(data) = &file.data {
                        item["data"] = json!(data);
                        item["source"] = json!({"type":"inline"});
                    } else {
                        item["source"] = json!({"type":"uri","uri":file.uri});
                    }
                    item
                })
                .collect::<Vec<_>>()
        );
    }
    body
}

/// A call through Kuvo's call_tool is kept as the tool it ran, with that tool's arguments, so its
/// step, its card and what it shows are the same as when the tool is called directly.
fn as_run(name: String, state: ToolState) -> (String, ToolState) {
    let input = match &state {
        ToolState::Running { input }
        | ToolState::Completed { input, .. }
        | ToolState::Failed { input, .. } => input,
        // (Shown as the tool it runs as soon as its input names it.)
        ToolState::Streaming(text) => {
            let named = kuvo_store::own_tools::streamed(text)
                .and_then(|inner| kuvo_store::own_tools::called(&name, &serde_json::json!({"name": inner})));
            return match named {
                Some((name, _)) => (name, ToolState::Streaming(String::new())),
                None => (name, state),
            };
        }
    };
    let Some((name, arguments)) = kuvo_store::own_tools::called(&name, input) else {
        return (name, state);
    };
    let state = match state {
        ToolState::Running { .. } => ToolState::Running { input: arguments },
        ToolState::Completed { content, .. } => ToolState::Completed { input: arguments, content },
        ToolState::Failed { content, error, .. } => ToolState::Failed { input: arguments, content, error },
        streaming @ ToolState::Streaming(_) => streaming,
    };
    (name, state)
}

fn tool(
    id: &str,
    name: &str,
    state: ToolState,
    metadata: &Map<String, Value>,
    created: u64,
    ran: Option<u64>,
    prior: Option<&Value>,
) -> Value {
    // The live step and its stop notifications must agree with the saved result.
    if let Some(done) = prior.filter(|part| tool_finished(part)) {
        return done.clone();
    }
    let now = now();
    let (mut state, running, completed) = match state {
        ToolState::Streaming(input) => (json!({"status":"streaming","input":input}), false, false),
        ToolState::Running { input } => (json!({"status":"running","input":input}), true, false),
        ToolState::Completed { input, content } => (
            json!({"status":"completed","input":input,"content":outputs(content)}),
            true,
            true,
        ),
        ToolState::Failed {
            input,
            content,
            error,
        } => (
            json!({"status":"error","input":input,"error":reason(&error),"content":outputs(content)}),
            true,
            true,
        ),
    };
    if !metadata.is_empty() {
        state["metadata"] = json!(metadata);
    }
    let mut time = json!({"created":created});
    if running {
        time["ran"] = json!(ran.unwrap_or(now));
    }
    if completed {
        time["completed"] = json!(saved_time(
            prior.filter(|part| part["state"]["status"] == state["status"]),
            "completed"
        ));
    }
    json!({"type":"tool", "id":id, "name":name, "state":state, "time":time})
}

/// A command that ends in an error keeps the last output it showed while it ran, where its
/// agent's word on how it ended says none (OpenCode's stop says only that it was aborted): a
/// stopped one shows it (`failure` in the box's words for the step).
fn keep_output(before: &Value, after: &mut Value) {
    if after["name"] != "shell"
        || after["state"]["status"] != "error"
        || after["state"]["metadata"]["output"].is_string()
    {
        return;
    }
    let Some(output) = before["state"]["metadata"]["output"]
        .as_str()
        .filter(|output| !output.is_empty())
    else {
        return;
    };
    let state = &mut after["state"];
    if !state["metadata"].is_object() {
        state["metadata"] = json!({});
    }
    state["metadata"]["output"] = json!(output);
}

fn outputs(content: Vec<ToolOutput>) -> Vec<Value> {
    content
        .into_iter()
        .map(|output| match output {
            ToolOutput::Text(text) => json!({"type":"text","text":text}),
            ToolOutput::File { uri, mime, name } => {
                let mut file = json!({"type":"file","uri":uri,"mime":mime});
                if let Some(name) = name {
                    file["name"] = json!(name);
                }
                file
            }
        })
        .collect()
}

fn idle(id: String, at: u64, result: &TurnResult, ran_on: &ModelRef) -> Value {
    let (outcome, error) = match &result.outcome {
        Outcome::Succeeded => ("succeeded", None),
        Outcome::Failed(error) => ("failed", Some(error)),
        Outcome::Interrupted => ("interrupted", None),
        // Stopped, by you or by its agent quitting: nothing failed to say.
        Outcome::AgentExited(_) => ("interrupted", None),
    };
    let mut row = json!({"type":"idle","id":id,"outcome":outcome,"time":{"created":at}});
    if let Some(error) = error {
        row["error"] = reason(error);
        // The failure may precede the first step. Keep the account it ran on
        // here, even after the conversation's model has changed.
        if error.limit.is_some()
            || kuvo_protocol::usage_limit::scope(&row["error"]).is_some()
            || matches!(error.kind.as_str(), kuvo_store::plan_refusal::KIND | "limit" | "agent" | "signin" | "provider.auth")
        {
            row["error"]["model"] = model(ran_on);
        }
    }
    if matches!(result.outcome, Outcome::AgentExited(_)) {
        row["reason"] = json!("agent-exit");
    }
    row
}

fn model(model: &ModelRef) -> Value {
    let mut body = json!({"providerID":model.provider,"id":model.id});
    if let Some(variant) = &model.variant {
        body["variant"] = json!(variant);
    }
    body
}

fn reason(error: &TurnError) -> Value {
    error.reason()
}

pub(crate) use kuvo_store::now_ms_u64 as now;

#[cfg(test)]
mod cuts;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{LimitWindow, PermissionMode, ToolOutput};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Ring(Mutex<Vec<(String, PlanLimitReading)>>);

    impl PlanLimits for Ring {
        fn heard(&self, account: &str, reading: &PlanLimitReading) {
            self.0
                .lock()
                .unwrap()
                .push((account.to_owned(), reading.clone()));
        }
    }

    /// What a turn writes is told as it's written: each block's words with where they go (in
    /// UTF-16 units, as clients count), its ordinal among its kind, a block ending as another part
    /// follows, and a tool call's start, call and end.
    #[tokio::test]
    async fn what_a_turn_writes_is_told_piece_by_piece_where_it_goes() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let input = TurnInput {
            id: "turn_told".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef { provider: "codex".into(), id: "gpt-test".into(), variant: None },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let told = Arc::new(Mutex::new(Vec::new()));
        let heard = told.clone();
        let mut projection = Projection::start(store, "ses_told".into(), "build".into(), &input, None, None)
            .await
            .unwrap()
            .telling(Arc::new(move |told| heard.lock().unwrap().push(told)));
        let text = |kind, delta: &str| TurnEvent::TextDelta { kind, block: None, delta: delta.into() };
        for event in [
            text(TextKind::Reasoning, "Thinking"),
            text(TextKind::Text, "Héllo 👋 "),
            text(TextKind::Text, "there."),
            TurnEvent::Tool { id: "c1".into(), name: "shell".into(), state: ToolState::Running { input: json!({"command": "ls"}) }, metadata: Map::new() },
            TurnEvent::Tool { id: "c1".into(), name: "shell".into(), state: ToolState::Completed { input: json!({"command": "ls"}), content: vec![ToolOutput::Text("a".into())] }, metadata: Map::new() },
            text(TextKind::Text, "Done."),
        ] {
            projection.rows(&event);
        }
        projection.tell();
        let words: Vec<_> = told.lock().unwrap().iter().map(|told| {
            let (kind, data) = told.words("ses_told");
            assert_eq!(data["sessionID"], "ses_told");
            (kind, data["ordinal"].clone(), data["at"].clone(), data["delta"].clone().as_str().map(str::to_owned).or(data["text"].as_str().map(str::to_owned)))
        }).collect();
        let none = Value::Null;
        assert_eq!(words, [
            ("session.step.started", none.clone(), none.clone(), None),
            ("session.reasoning.started", json!(0), none.clone(), None),
            ("session.reasoning.delta", json!(0), json!(0), Some("Thinking".into())),
            ("session.reasoning.ended", json!(0), none.clone(), Some("Thinking".into())),
            ("session.text.started", json!(0), none.clone(), None),
            ("session.text.delta", json!(0), json!(0), Some("Héllo 👋 ".into())),
            // (The wave is two UTF-16 units: nine in all before "there.".)
            ("session.text.delta", json!(0), json!(9), Some("there.".into())),
            ("session.text.ended", json!(0), none.clone(), Some("Héllo 👋 there.".into())),
            ("session.tool.input.started", none.clone(), none.clone(), None),
            ("session.tool.input.ended", none.clone(), none.clone(), Some("{\"command\":\"ls\"}".into())),
            ("session.tool.called", none.clone(), none.clone(), None),
            ("session.tool.success", none.clone(), none.clone(), None),
            ("session.text.started", json!(1), none.clone(), None),
            ("session.text.delta", json!(1), json!(0), Some("Done.".into())),
        ]);
    }

    /// A bot's note is told without its mark (#6628), whole or half written, where a client that
    /// heard only this puts it; the row keeps the bot's own words. A session's `[note]` is its words.
    #[tokio::test]
    async fn the_mark_of_a_bots_note_is_never_told() {
        for (bot, told_words) in [(true, "**All** quiet."), (false, "**[note] All** quiet.")] {
            let home = tempfile::tempdir().unwrap();
            let store = SessionStore::new(home.path().to_owned());
            let input = TurnInput {
                id: "turn_note".into(),
                kind: TurnKind::AgentStarted,
                model: ModelRef { provider: "codex".into(), id: "gpt-test".into(), variant: None },
                instructions: String::new(),
                permissions: PermissionMode::AskFirst,
                plan: false,
                start_cancel: Default::default(),
                bot,
            };
            let told = Arc::new(Mutex::new(Vec::new()));
            let heard = told.clone();
            let mut projection = Projection::start(store, "ses_note".into(), "build".into(), &input, None, None)
                .await
                .unwrap()
                .telling(Arc::new(move |told| heard.lock().unwrap().push(told)));
            for piece in ["*", "*[no", "te]", " ", "All** qu", "iet."] {
                projection.rows(&TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: piece.into() });
            }
            let row = projection.rows(&TurnEvent::Tool { id: "c1".into(), name: "shell".into(), state: ToolState::Running { input: json!({"command": "ls"}) }, metadata: Map::new() });
            projection.tell();
            let (mut client, mut whole) = (String::new(), None);
            for (kind, data) in told.lock().unwrap().iter().map(|told| told.words("ses_note")) {
                match kind {
                    "session.text.delta" => {
                        assert_eq!(data["at"].as_u64().unwrap() as usize, turn_told::units(&client));
                        client.push_str(data["delta"].as_str().unwrap());
                        assert!(!bot || !client.contains('['), "{client}");
                    }
                    "session.text.ended" => whole = data["text"].as_str().map(str::to_owned),
                    _ => {}
                }
            }
            assert_eq!((client.as_str(), whole.as_deref()), (told_words, Some(told_words)));
            assert_eq!(row.last().unwrap()["content"][0]["text"], "**[note] All** quiet.");
        }
    }

    /// A command stopped while it ran keeps the last output it showed (#5594): when its agent says
    /// it ended with none (as OpenCode's stop does), and when the turn ends with it still running
    /// (as Codex's does).
    #[tokio::test]
    async fn a_stopped_command_keeps_the_last_output_it_showed() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let input = TurnInput {
            id: "turn_stop".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef { provider: "codex".into(), id: "gpt-test".into(), variant: None },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let mut projection = Projection::start(store, "ses_stop".into(), "build".into(), &input, None, None).await.unwrap();
        let command = json!({"command": "npm test"});
        let running = |id: &str, output: &str| TurnEvent::Tool {
            id: id.into(),
            name: "shell".into(),
            state: ToolState::Running { input: command.clone() },
            metadata: Map::from_iter([("output".to_owned(), json!(output))]),
        };
        let state = |rows: &[Value], id: &str| {
            rows.iter().flat_map(|row| row["content"].as_array().cloned().unwrap_or_default())
                .find(|part| part["id"] == id).map(|part| part["state"].clone()).unwrap()
        };
        projection.rows(&running("c1", "1 passed\n"));
        let failed = projection.rows(&TurnEvent::Tool {
            id: "c1".into(),
            name: "shell".into(),
            state: ToolState::Failed {
                input: command.clone(),
                content: Vec::new(),
                error: TurnError { kind: "aborted".into(), message: "Tool execution aborted".into(), status: None, limit: None },
            },
            metadata: Map::from_iter([("shellID".to_owned(), json!("sh_1"))]),
        });
        let failed = state(&failed, "c1");
        assert_eq!((failed["status"].clone(), failed["metadata"]["output"].clone()), (json!("error"), json!("1 passed\n")));
        assert_eq!(failed["metadata"]["shellID"], "sh_1");

        projection.rows(&running("c2", "2 passed\n"));
        let stopped = state(&projection.stop_tools(true), "c2");
        assert_eq!(stopped["error"], json!({"type": "aborted", "message": "Stopped."}));
        assert_eq!(stopped["metadata"]["output"], "2 passed\n");
    }

    /// A tool an agent runs through Kuvo's call_tool is kept as that tool, with its arguments: its
    /// step, card and what it shows are as when it's called directly.
    #[tokio::test]
    async fn a_call_through_call_tool_is_kept_as_the_tool_it_ran() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let input = TurnInput {
            id: "turn_call".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef { provider: "antigravity".into(), id: "test".into(), variant: None },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let mut projection = Projection::start(store, "ses_call".into(), "build".into(), &input, None, None).await.unwrap();
        let through = json!({"name": "show_in_panel", "arguments": {"path": "/tmp/plan.md"}});
        let part = |rows: &[Value]| {
            rows.iter().flat_map(|row| row["content"].as_array().cloned().unwrap_or_default())
                .find(|part| part["id"] == "c1").unwrap()
        };
        let streaming = projection.rows(&TurnEvent::Tool { id: "c1".into(), name: "kuvo_call_tool".into(), state: ToolState::Streaming("{\"name\":".into()), metadata: Map::new() });
        assert_eq!(part(&streaming)["name"], "kuvo_call_tool");
        // (As the tool it runs once its input names it, before its arguments come.)
        let named = projection.rows(&TurnEvent::Tool { id: "c1".into(), name: "kuvo_call_tool".into(), state: ToolState::Streaming("{\"name\":\"show_in_panel\",\"argu".into()), metadata: Map::new() });
        assert_eq!(part(&named)["name"], "kuvo_show_in_panel");
        projection.rows(&TurnEvent::Tool { id: "c1".into(), name: "kuvo_call_tool".into(), state: ToolState::Running { input: through.clone() }, metadata: Map::new() });
        let done = projection.rows(&TurnEvent::Tool {
            id: "c1".into(),
            name: "kuvo_call_tool".into(),
            state: ToolState::Completed { input: through, content: vec![ToolOutput::Text("Shown.".into())] },
            metadata: Map::new(),
        });
        let done = part(&done);
        assert_eq!(done["name"], "kuvo_show_in_panel");
        assert_eq!(done["state"]["input"], json!({"path": "/tmp/plan.md"}));
        assert_eq!(done["state"]["status"], "completed");
    }

    /// A long reply written fast: every piece is told as it comes, but its step is saved at most
    /// every `SAVE_EVERY`, and whole as the step ends.
    #[tokio::test(start_paused = true)]
    async fn a_long_fast_reply_is_told_piece_by_piece_and_saved_at_most_every_half_second() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let header = json!({"id": "ses_saves", "title": "Saves", "location": {"directory": home.path()},
            "model": {"providerID": "codex", "id": "gpt-test"}, "time": {"created": 1, "updated": 1}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let input = TurnInput {
            id: "turn_saves".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef { provider: "codex".into(), id: "gpt-test".into(), variant: None },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let deltas = Arc::new(Mutex::new(0usize));
        let heard = deltas.clone();
        let mut projection = Projection::start(store.clone(), "ses_saves".into(), "build".into(), &input, None, None)
            .await
            .unwrap()
            .telling(Arc::new(move |told| if told.is_delta() { *heard.lock().unwrap() += 1 }));
        let live = |event| EventEnvelope { position: None, delivery: crate::session::Delivery::Live, event };
        let piece = || live(TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: "word ".into() });
        let saved = |store: SessionStore| async move {
            let rows = store.turn_messages("ses_saves", row_prefix("turn_saves")).await.unwrap();
            rows.iter().flat_map(|row| row["content"].as_array().cloned().unwrap_or_default())
                .filter_map(|part| part["text"].as_str().map(str::to_owned)).collect::<String>()
        };
        projection.apply(&live(TurnEvent::StepStarted { model: None })).await.unwrap();
        for _ in 0..400 {
            projection.apply(&piece()).await.unwrap();
        }
        assert_eq!(*deltas.lock().unwrap(), 400, "each piece told as it came");
        assert_eq!(saved(store.clone()).await, "", "none of it saved within the half second");
        assert!(projection.save_at().is_some());
        tokio::time::advance(SAVE_EVERY).await;
        projection.apply(&piece()).await.unwrap();
        assert_eq!(saved(store.clone()).await, "word ".repeat(401), "saved once the half second was up");
        assert_eq!(projection.save_at(), None);
        for _ in 0..200 {
            projection.apply(&piece()).await.unwrap();
        }
        projection.apply(&live(TurnEvent::StepEnded { usage: None, finish: Some("stop".into()), error: None })).await.unwrap();
        assert_eq!(saved(store).await, "word ".repeat(601), "whole as the step ended");
        assert_eq!(*deltas.lock().unwrap(), 601);
    }

    /// A conversation's own turn under way (its saves wait out a held database until `stop`), with
    /// "Before " saved.
    async fn under_way(home: &std::path::Path, session: &str) -> (SessionStore, Projection, tokio_util::sync::CancellationToken) {
        let store = SessionStore::new(home.to_owned());
        let header = json!({"id": session, "title": "Held", "location": {"directory": home},
            "model": {"providerID": "codex", "id": "gpt-test"}, "time": {"created": 1, "updated": 1}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let input = TurnInput {
            id: "turn_held".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef { provider: "codex".into(), id: "gpt-test".into(), variant: None },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let stop = tokio_util::sync::CancellationToken::new();
        let waits = Waits { pause: Default::default(), stop: stop.clone(), making_way: Default::default(), superseded: Default::default() };
        let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None)
            .await
            .unwrap()
            .waiting(waits);
        projection.apply(&live(TurnEvent::StepStarted { model: None })).await.unwrap();
        projection.apply(&words("Before ")).await.unwrap();
        projection.save().await.unwrap();
        (store, projection, stop)
    }

    #[tokio::test]
    async fn a_listed_window_waits_for_the_outcome_and_never_overrides_the_agent() {
        for reported in [None, Some(4096)] {
            let home = tempfile::tempdir().unwrap();
            let id = "ses_window";
            let (store, mut projection, _stop) = under_way(home.path(), id).await;
            let read = || kuvo_store::files::file_stamp(&home.path().join(id).join("session.json")).unwrap();
            let before = read();
            let fields = store.read(id).await.unwrap().unwrap().into_fields();
            store.remember_listed_window(id, &fields, 8192);
            assert_eq!(before, read(), "listing a model should not publish a header");
            if reported.is_some() {
                projection.apply(&live(TurnEvent::Context { used: Some(4), window: reported })).await.unwrap();
            }
            projection.apply(&live(TurnEvent::Finished(TurnResult {
                outcome: Outcome::Succeeded, took_prompt: true, missed: Vec::new(),
            }))).await.unwrap();
            let header = store.read(id).await.unwrap().unwrap().into_fields();
            assert_eq!(header["outcome"], "succeeded");
            assert_eq!(header["contextWindow"], reported.unwrap_or(8192));
        }
    }

    #[tokio::test]
    async fn a_whole_block_repairs_the_saved_step_even_after_the_next_started() {
        let home = tempfile::tempdir().unwrap();
        let id = "ses_gap";
        let (store, mut projection, _stop) = under_way(home.path(), id).await;
        let full = TurnEvent::TextSnapshot { kind:TextKind::Text, block:"part".into(), text:"abcdefghi".into() };
        for event in [
            TurnEvent::TextDelta { kind:TextKind::Text, block:Some("part".into()), delta:"abcghi".into() },
            TurnEvent::StepStarted { model:None }, full.clone(), full,
        ] {
            projection.apply(&live(event)).await.unwrap();
        }
        projection.save().await.unwrap();
        let rows = store.message_page(id, None, 10, crate::session_store::MessageOrder::NewestFirst)
            .await.unwrap().unwrap().messages;
        let words: Vec<_> = rows.iter().flat_map(|r| r["content"].as_array().into_iter().flatten())
            .filter_map(|part| part["text"].as_str()).collect();
        assert_eq!(words, ["Before ", "abcdefghi"]);

        let other = tempfile::tempdir().unwrap();
        let start = TurnEvent::StepStarted { model: None };
        let end = TurnEvent::StepEnded { usage: None, finish: Some("stop".into()), error: None };
        let mut reopened = recover_steps(other.path(), &[start.clone(),
            TurnEvent::TextDelta { kind: TextKind::Text, block: Some("part".into()), delta:"abcghi".into() },
            end.clone(),
        ]).await;
        for event in [start,
            TurnEvent::TextSnapshot { kind:TextKind::Text, block:"part".into(), text:"abcdefghi".into() },
            end,
        ] { reopened.apply(&replay(event)).await.unwrap(); }
        reopened.save().await.unwrap();
        let rows = reopened.store.turn_messages(&reopened.session, row_prefix(&reopened.turn)).await.unwrap();
        assert_eq!(rows[0]["content"][0]["text"], "abcdefghi");
    }

    #[tokio::test]
    async fn a_streamed_question_keeps_its_identity_and_choices_once() {
        let home = tempfile::tempdir().unwrap();
        let session = "ses_cards";
        let (store, mut projection, _stop) = under_way(home.path(), session).await;
        let mut lane = crate::codex::projection::Lane::new("turn_held", "test", false);
        let words = "Which size?\n- Small\n- Large";
        lane.notification("item/agentMessage/delta", &json!({"itemId":"one","delta":words}));
        lane.notification("item/completed", &json!({"item":{
            "type":"agentMessage","id":"one","text":words,
            "questions":[{"title":"Which size?","options":["Small","Large"]}]
        }}));
        for event in lane.take() {
            projection.apply(&live(event)).await.unwrap();
        }
        projection.save().await.unwrap();
        let rows = store.message_page(session, None, 5, crate::session_store::MessageOrder::NewestFirst)
            .await.unwrap().unwrap().messages;
        let parts = rows[0]["content"].as_array().unwrap();
        let text: String = parts.iter().filter_map(|part| part["text"].as_str()).collect();
        assert_eq!(text.matches("Which size?").count(), 1);
        assert_eq!(text.matches("Small").count(), 1);
        assert_eq!(parts.last().unwrap()["questionID"], "codex-question-one");
    }

    pub(super) fn live(event: TurnEvent) -> EventEnvelope {
        EventEnvelope { position: None, delivery: crate::session::Delivery::Live, event }
    }

    fn words(text: &str) -> EventEnvelope {
        live(TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: text.into() })
    }

    /// `session`'s transcript database taken by another connection until it's dropped: from its
    /// writers, or (`readers`) from its readers too, as one in exclusive locking mode takes it.
    fn hold(home: &std::path::Path, session: &str, readers: bool) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(home.join(session).join("messages-v1.sqlite")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        if readers {
            db.execute_batch("PRAGMA locking_mode=EXCLUSIVE").unwrap();
        }
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        db
    }

    /// What the turn's steps say as saved, and its end's outcome.
    async fn saved(store: &SessionStore, session: &str) -> (String, Option<Value>) {
        let rows = store.turn_messages(session, row_prefix("turn_held")).await.unwrap();
        let said = rows.iter().filter(|row| row["type"] == "assistant")
            .flat_map(|row| row["content"].as_array().cloned().unwrap_or_default())
            .filter_map(|part| part["text"].as_str().map(str::to_owned)).collect();
        let idle = rows.iter().find(|row| row["type"] == "idle").map(|row| row["outcome"].clone());
        (said, idle)
    }

    /// A save refused a moment before Stop, by a database let go of since: the turn's end, written
    /// as Stop ends it, saves what was kept with it (it isn't left for a later save that never
    /// comes).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_turns_end_saves_what_was_kept_once_its_database_is_free() {
        let home = tempfile::tempdir().unwrap();
        let (store, mut projection, stop) = under_way(home.path(), "ses_kept_stop").await;
        let held = hold(home.path(), "ses_kept_stop", false);
        projection.apply(&words("the stop")).await.unwrap();
        projection.save().await.unwrap();
        assert!(projection.save_at().is_some_and(|at| at > tokio::time::Instant::now()), "its save was refused");
        drop(held);
        stop.cancel();
        projection.apply(&live(TurnEvent::Finished(TurnResult {
            outcome: Outcome::Interrupted,
            took_prompt: true,
            missed: Vec::new(),
        }))).await.expect("its end wasn't saved");
        assert_eq!(saved(&store, "ses_kept_stop").await, ("Before the stop".into(), Some(json!("interrupted"))));
    }

    /// A turn stopped while another writer holds its database a moment longer (a third of a
    /// second): its end waits that moment, as any write would, and saves what was kept with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_turns_end_waits_a_moment_for_its_held_database() {
        let home = tempfile::tempdir().unwrap();
        let (store, mut projection, stop) = under_way(home.path(), "ses_moment_stop").await;
        let held = hold(home.path(), "ses_moment_stop", false);
        projection.apply(&words("the stop")).await.unwrap();
        projection.save().await.unwrap();
        assert!(projection.save_at().is_some_and(|at| at > tokio::time::Instant::now()), "its save was refused");
        stop.cancel();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        projection.apply(&live(TurnEvent::Finished(TurnResult {
            outcome: Outcome::Interrupted,
            took_prompt: true,
            missed: Vec::new(),
        }))).await.expect("its end gave up on a moment's writer");
        assert_eq!(saved(&store, "ses_moment_stop").await, ("Before the stop".into(), Some(json!("interrupted"))));
    }

    /// A turn whose saves all went through ends while another holds its database from its readers
    /// too, for three seconds: noting what its agent saw, which reads the transcript, waits too.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turns_end_waits_for_a_database_held_from_its_readers() {
        let home = tempfile::tempdir().unwrap();
        let (store, mut projection, _stop) = under_way(home.path(), "ses_held_seen").await;
        let held = hold(home.path(), "ses_held_seen", true);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            drop(held);
        });
        // (A failed turn that took no prompt: what it saw is worked out from its saved rows.)
        let error = TurnError { kind: "agent".into(), message: "It broke.".into(), status: None, limit: None };
        projection.apply(&live(TurnEvent::Finished(TurnResult {
            outcome: Outcome::Failed(error),
            took_prompt: false,
            missed: Vec::new(),
        }))).await.expect("its end gave up on the held database");
        assert_eq!(saved(&store, "ses_held_seen").await, ("Before ".into(), Some(json!("failed"))));
    }

    #[tokio::test]
    async fn cutting_replay_at_step_start_keeps_a_finished_tool() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_replay";
        let mut input = input("msg_replay");
        store.create(json!({
            "id": session, "location":{"directory":home.path()},
            "model":{"providerID":input.model.provider,"id":input.model.id},
            "time":{"created":1,"updated":1}
        }).as_object().unwrap().clone()).await.unwrap();
        let tool = json!({"type":"tool","id":"t","state":{"status":"completed","output":"result"}});
        store.write_messages(session, vec![
            json!({"type":"user","id":input.id,"text":"Go","time":{"created":1}}),
            json!({"type":"assistant","id":"msg_msg_replay_1","content":[tool],"time":{"created":2}})
        ]).await.unwrap();
        input.kind = TurnKind::Recover { note: crate::hold::TurnNote {
            session:session.into(), from:0, turn:Some(input.id.clone()),
            request:None, earlier:Vec::new(), sent_at:None, state:None, replay_gap:false,
        }};
        let mut replay = Projection::start(store, session.into(), "build".into(), &input, None, None).await.unwrap();
        replay.apply(&live(TurnEvent::StepStarted { model: None })).await.unwrap();
        drop(replay);
        let reopened = SessionStore::new(home.path().to_owned());
        reopened.repair(session).await.unwrap();
        let rows = reopened.turn_messages(session, row_prefix(&input.id)).await.unwrap();
        assert_eq!(rows.iter().find(|row| row["type"]=="assistant").unwrap()["content"][0], tool);
    }

    async fn recover_steps(home: &std::path::Path, events: &[TurnEvent]) -> Projection {
        let store = SessionStore::new(home.to_owned());
        let session = "ses_recovered";
        let mut input = input("msg_original");
        input.model.provider = "codex-cli".into();
        store.create(json!({
            "id":session, "location":{"directory":home},
            "model":{"providerID":input.model.provider,"id":input.model.id},
            "time":{"created":1,"updated":1}, "tokens":{"input":5}, "cost":1.0
        }).as_object().unwrap().clone()).await.unwrap();
        store.write_messages(session, vec![json!({"type":"user","id":input.id,"text":"Go","time":{"created":1}})]).await.unwrap();
        let mut writer = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None).await.unwrap();
        for event in events {
            writer.apply(&live(event.clone())).await.unwrap();
        }
        writer.save().await.unwrap();
        drop(writer);
        input.kind = TurnKind::Recover { note: crate::hold::TurnNote {
            session:session.into(), from:0, turn:Some(input.id.clone()),
            request:None, earlier:Vec::new(), sent_at:None, state:None, replay_gap:false,
        }};
        Projection::start(store, session.into(), "build".into(), &input, None, None).await.unwrap()
    }

    pub(super) fn replay(event: TurnEvent) -> EventEnvelope {
        EventEnvelope { event, position: None, delivery: crate::session::Delivery::Replay }
    }

    #[tokio::test]
    async fn an_omitted_notice_stays_until_the_replacement_answer_commits() {
        let home = tempfile::tempdir().unwrap();
        let start = TurnEvent::StepStarted { model: None };
        let text = |s: &str| TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: s.into() };
        let mut p = recover_steps(home.path(), &[
            TurnEvent::Notice("Working".into()), start.clone(), text("Draft"),
        ]).await;
        p.apply(&replay(start.clone())).await.unwrap();
        p.save().await.unwrap();
        let store = p.store.clone();
        let session = p.session.clone();
        let mut input = input(&p.turn);
        input.model = p.model.clone();
        drop(p);
        let rows = store.turn_messages(&session, row_prefix(&input.id)).await.unwrap();
        assert_eq!(rows[0]["type"], "synthetic");
        assert_eq!(rows[1]["content"][0]["text"], "Draft");
        input.kind = TurnKind::Recover { note: crate::hold::TurnNote {
            session:session.clone(), from:0, turn:Some(input.id.clone()), request:None,
            earlier:Vec::new(), sent_at:None, state:None, replay_gap:false,
        }};
        let mut p = Projection::start(store.clone(), session.clone(), "build".into(), &input, None, None).await.unwrap();
        p.apply(&replay(start)).await.unwrap();
        p.apply(&replay(text("Corrected"))).await.unwrap();
        p.finish(TurnResult { outcome:Outcome::Succeeded, took_prompt:true, missed:vec![] }).await.unwrap();
        let kept = store.turn_messages(&session, row_prefix(&input.id)).await.unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0]["id"], rows[1]["id"]);
        assert_eq!(kept[0]["content"][0]["text"], "Corrected");
        assert_eq!(kept[1]["type"], "idle");
    }

    #[tokio::test]
    async fn only_confirmed_words_replace_an_unfinished_answer_after_adoption() {
        let text = |words: &str| TurnEvent::TextDelta {
            kind: TextKind::Text, block: None, delta: words.into(),
        };
        let end = TurnEvent::StepEnded { usage: None, finish: None, error: None };
        for (finished, fresh, stop, expected) in [
            (false, false, true, "Earlier draft"),
            (false, false, false, "New"),
            (false, true, true, "New"),
            (true, true, false, "Earlier draft"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let mut events = vec![TurnEvent::StepStarted { model: None }, text("Earlier draft")];
            if finished { events.push(end.clone()); }
            let mut p = recover_steps(home.path(), &events).await;
            p.apply(&replay(events[0].clone())).await.unwrap();
            let say = if fresh { live } else { replay };
            p.apply(&say(text("New"))).await.unwrap();
            p.save().await.unwrap();
            let rows = p.store.turn_messages(&p.session, row_prefix(&p.turn)).await.unwrap();
            let before = if fresh && !finished { "New" } else { "Earlier draft" };
            assert_eq!(rows[0]["content"][0]["text"], before);
            if stop {
                p.stopped().await.unwrap();
            } else {
                p.apply(&say(end.clone())).await.unwrap();
            }
            let rows = p.store.turn_messages(&p.session, row_prefix(&p.turn)).await.unwrap();
            assert_eq!(rows[0]["content"][0]["text"], expected, "finished={finished} fresh={fresh} stop={stop}");
        }
    }

    #[tokio::test]
    async fn splitting_a_recovered_step_places_its_answer_and_tool_only_after_the_steer() {
        let tool = TurnEvent::Tool {
            id:"result".into(), name:"shell".into(), metadata:Map::new(),
            state:ToolState::Completed { input:json!({}), content:vec![ToolOutput::Text("ok".into())] },
        };
        for (separate, cut) in [(true, false), (true, true), (false, true)] {
            let home = tempfile::tempdir().unwrap();
            let block = |text: &str| TurnEvent::TextDelta {
                kind: TextKind::Text, block: separate.then(|| text.into()), delta: text.into(),
            };
            let events = [block("Before. "), block("After"), tool.clone()];
            // The answer and tool can be new, or saved before a replay cut just before the tool.
            let mut p = recover_steps(home.path(), if cut { &events } else { &events[..1] }).await;
            p.apply(&replay(events[0].clone())).await.unwrap();
            if !cut {
                p.apply(&replay(TurnEvent::ReplayCaughtUp)).await.unwrap();
            }
            let mut sent = crate::inbox::Input::new("msg_steer".into(), "Check".into(), vec![], crate::inbox::Delivery::Steer);
            sent.steer_receipt = serde_json::from_value(json!({
                "provider":"codex-cli", "underWay":true, "taken":true,
                "receipt":{"thread":"native","turn":"turn","message":"msg_steer"},
            })).unwrap();
            p.store.edit_line(&p.session, move |line| { line.inputs.push(sent); ((), true) }).await.unwrap().unwrap();
            let taken = TurnEvent::Message { id:"msg_steer".into(), read:MessageRead::AfterStep };
            if cut {
                p.apply(&replay(taken)).await.unwrap();
                p.apply(&replay(events[1].clone())).await.unwrap();
                p.stopped().await.unwrap();
            } else {
                p.apply(&live(taken)).await.unwrap();
                p.apply(&live(events[1].clone())).await.unwrap();
                p.apply(&live(tool.clone())).await.unwrap();
                p.finish(TurnResult { outcome:Outcome::Succeeded, took_prompt:true, missed:vec![] }).await.unwrap();
            }
            let page = p.store.message_page(&p.session, None, 10, crate::session_store::MessageOrder::OldestFirst).await.unwrap().unwrap();
            let mut words = Vec::new();
            for row in &page.messages {
                if let Some(text) = row["text"].as_str() {
                    words.push(text);
                }
                for part in row["content"].as_array().into_iter().flatten() {
                    words.push(part["text"].as_str().or_else(|| part["id"].as_str()).unwrap().trim());
                }
            }
            assert_eq!(words, ["Go", "Before.", "Check", "After", "result"], "separate {separate}, cut {cut}");
        }
    }

    #[tokio::test]
    async fn a_cut_replay_counts_each_saved_steps_usage_once() {
        let events = [2, 3].into_iter().flat_map(|n| [
            TurnEvent::StepStarted { model: None },
            TurnEvent::StepEnded { usage: Some(Usage {
                input:n, output:n*2, reasoning:n, cache_read:n, cache_write:n, cost:Some(0.25), model:None,
            }), finish:Some("tool".into()), error:None },
        ]).collect::<Vec<_>>();
        for cut in 0..=events.len() {
            let home = tempfile::tempdir().unwrap();
            let usage = Arc::new(Mutex::new(Vec::new()));
            let heard = usage.clone();
            let mut p = recover_steps(home.path(), &events).await.telling(Arc::new(move |event| {
                if let Told::Usage { tokens, cost } = event {
                    heard.lock().unwrap().push((tokens, cost));
                }
            }));
            for event in &events[..cut] {
                p.apply(&replay(event.clone())).await.unwrap();
            }
            p.stopped().await.unwrap();
            let header = p.store.read(&p.session).await.unwrap().unwrap();
            let tokens = json!({"input":10,"output":10,"reasoning":5,"cache":{"read":5,"write":5}});
            assert_eq!(header.shared_fields()["tokens"], tokens, "cut at {cut}");
            assert_eq!(header.shared_fields()["cost"], json!(1.5));
            assert_eq!(*usage.lock().unwrap(), [(tokens, json!(1.5))]);
        }
    }

    #[tokio::test]
    async fn cutting_replay_after_each_event_keeps_all_finished_tools_and_later_steps() {
        let mut events = Vec::new();
        for pair in [["first", "second"], ["third", "fourth"]] {
            events.push(TurnEvent::StepStarted { model: None });
            for id in pair {
                for state in [
                    ToolState::Running { input: json!({}) },
                    ToolState::Completed { input: json!({}), content: vec![ToolOutput::Text(id.into())] },
                ] {
                    events.push(TurnEvent::Tool { id: id.into(), name: "shell".into(), state, metadata: Map::new() });
                }
            }
            events.push(TurnEvent::StepEnded { usage: None, finish: Some("tool".into()), error: None });
        }
        for cut in 0..=events.len() {
            let home = tempfile::tempdir().unwrap();
            let store = SessionStore::new(home.path().to_owned());
            let session = "ses_cut";
            let mut input = input("msg_cut");
            store.create(json!({
                "id":session, "location":{"directory":home.path()},
                "model":{"providerID":input.model.provider,"id":input.model.id},
                "time":{"created":1,"updated":1}
            }).as_object().unwrap().clone()).await.unwrap();
            store.write_messages(session, vec![json!({"type":"user","id":input.id,"text":"Go","time":{"created":1}})]).await.unwrap();
            let mut writer = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None).await.unwrap();
            for event in &events {
                writer.apply(&live(event.clone())).await.unwrap();
            }
            drop(writer);
            let saved = store.turn_messages(session, row_prefix(&input.id)).await.unwrap();
            assert_eq!(saved.len(), 2);
            input.kind = TurnKind::Recover { note: crate::hold::TurnNote {
                session:session.into(), from:0, turn:Some(input.id.clone()),
                request:None, earlier:Vec::new(), sent_at:None, state:None, replay_gap:false,
            }};
            let mut replay = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None).await.unwrap();
            for event in &events[..cut] {
                replay.apply(&EventEnvelope { event: event.clone(), position: None, delivery: crate::session::Delivery::Replay }).await.unwrap();
            }
            assert_eq!(store.turn_messages(session, row_prefix(&input.id)).await.unwrap(), saved, "during replay at {cut}");
            replay.stopped().await.unwrap();
            drop(replay);
            let reopened = SessionStore::new(home.path().to_owned());
            let mut rows = reopened.turn_messages(session, row_prefix(&input.id)).await.unwrap();
            assert_eq!(rows.pop().unwrap()["outcome"], "interrupted");
            assert_eq!(rows, saved, "stopped after event {cut}");
        }
    }

    #[tokio::test]
    async fn repairing_an_idle_turn_recovers_the_outcome_after_a_header_failure() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_idle";
        store.create(json!({
            "id": session, "location":{"directory":home.path()},
            "outcome":"succeeded","time":{"created":1,"updated":1,"idle":1}
        }).as_object().unwrap().clone()).await.unwrap();
        store.write_messages(session, vec![
            json!({"type":"user","id":"msg_1","text":"Go","time":{"created":2}}),
            json!({"type":"idle","id":"msg_2","outcome":"failed","time":{"created":5}}),
            json!({"type":"model-switched","id":"msg_3","time":{"created":6}})
        ]).await.unwrap();
        assert!(!store.last_succeeded(session).await.unwrap());
        assert!(store.repair(session).await.unwrap());
        assert_eq!(store.read(session).await.unwrap().unwrap().outcome(), Some("failed"));
        assert!(!store.repair(session).await.unwrap());
    }

    /// When the restarted process is itself carried through a resident update,
    /// its replay must not replace output from the interrupted process.
    #[tokio::test]
    async fn agent_exit_replay_keeps_previous_process_output() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_replay";
        let mut input = input("msg_replay");
        store.create(json!({
            "id": session, "location": {"directory": home.path()},
            "model": {"providerID": input.model.provider, "id": input.model.id},
            "time": {"created": 1, "updated": 1}
        }).as_object().unwrap().clone()).await.unwrap();
        store.write_messages(session, vec![
            json!({"type":"user","id":input.id,"text":"Original request","time":{"created":1}}),
            json!({"type":"assistant","id":"msg_msg_replay_1","content":[{"type":"text","text":"Before the crash"}],"time":{"created":2,"completed":3}}),
            json!({"type":"synthetic","id":"msg_msg_replay_2","text":"Resuming","time":{"created":4},"metadata":{"kuvo":{"notice":true,"nativeAttempt":true}}}),
            json!({"type":"assistant","id":"msg_msg_replay_3","content":[{"type":"text","text":"Started again"}],"time":{"created":5}})
        ]).await.unwrap();
        input.kind = TurnKind::Recover { note: crate::hold::TurnNote {
            session: session.into(), from: 0, turn: Some(input.id.clone()),
            request: None, earlier: Vec::new(), sent_at: None, state: None, replay_gap: false,
        }};
        let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None).await.unwrap();
        projection.apply(&EventEnvelope {
            position: None, delivery: crate::session::Delivery::Replay,
            event: TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: "Started again and finished".into() },
        }).await.unwrap();
        projection.finish(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] }).await.unwrap();
        let rows = store.turn_messages(session, row_prefix(&input.id)).await.unwrap();
        let text: Vec<_> = rows.iter().filter(|row| row["type"] == "assistant")
            .map(|row| row["content"][0]["text"].as_str().unwrap()).collect();
        assert_eq!(text, ["Before the crash", "Started again and finished"]);
        assert_eq!(rows.last().unwrap()["outcome"], "succeeded");
    }

    /// A turn taken up by the next resident is told again from its start: each message stands where
    /// it stood, once, and every row is the one it was, wherever the first resident went. Also
    /// where only Kuvo knew when the agent read it, which nothing says again.
    #[tokio::test]
    async fn a_turn_told_again_keeps_each_message_where_it_was_read() {
        let text = |delta: &str| TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: delta.into() };
        let tool = |id: &str, done: bool| TurnEvent::Tool {
            id: id.into(), name: "shell".into(), metadata: Map::new(),
            state: if done { ToolState::Completed { input: json!({}), content: vec![ToolOutput::Text("ok".into())] } } else { ToolState::Running { input: json!({}) } },
        };
        let read = |read| TurnEvent::Message { id: "msg_sent".into(), read };
        for says in [MessageRead::Now, MessageRead::AfterStep] {
            let mut events = vec![text("Working."), tool("one", false), tool("one", true), text("Almost"), text(" done.")];
            match says {
                MessageRead::Now => events.push(read(says)),
                // (It got it in its last words, and reads it once this tool is done.)
                _ => events.extend([read(says), tool("two", false), tool("two", true)]),
            }
            let first_after = events.len() + 1;
            events.extend([text("On it."), tool("three", false), tool("three", true), text("Done.")]);
            let mut whole: Option<Vec<Value>> = None;
            for cut in std::iter::once(events.len()).chain(0..events.len()) {
                if says == MessageRead::AfterStep && cut < first_after {
                    continue;
                }
                let home = tempfile::tempdir().unwrap();
                let store = SessionStore::new(home.path().to_owned());
                let session = "ses_again";
                let mut input = input("msg_turn");
                store.create(json!({
                    "id": session, "location": {"directory": home.path()},
                    "model": {"providerID": input.model.provider, "id": input.model.id},
                    "time": {"created": 1, "updated": 1}
                }).as_object().unwrap().clone()).await.unwrap();
                store.write_messages(session, vec![json!({"type":"user","id":input.id,"text":"Go","time":{"created":1}})]).await.unwrap();
                let mut sent = crate::inbox::Input::new("msg_sent".into(), "And this".into(), vec![], crate::inbox::Delivery::Steer);
                sent.steer_receipt = serde_json::from_value(json!({
                    "provider": input.model.provider, "underWay": true, "taken": true,
                    "receipt": {"thread": "native", "turn": "turn", "message": "msg_sent"},
                })).unwrap();
                store.edit_line(session, move |line| { line.inputs.push(sent); ((), true) }).await.unwrap().unwrap();
                let say = |event: &TurnEvent, delivery| EventEnvelope { position: None, delivery, event: event.clone() };
                let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None).await.unwrap();
                for event in &events[..cut] {
                    projection.apply(&say(event, crate::session::Delivery::Live)).await.unwrap();
                }
                if cut < events.len() {
                    drop(projection);
                    input.kind = TurnKind::Recover { note: crate::hold::TurnNote {
                        session: session.into(), from: 0, turn: Some(input.id.clone()),
                        request: None, earlier: Vec::new(), sent_at: None, state: None, replay_gap: false,
                    }};
                    projection = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None).await.unwrap();
                    for event in &events[..cut] {
                        if !matches!(event, TurnEvent::Message { read: MessageRead::AfterStep, .. }) {
                            projection.apply(&say(event, crate::session::Delivery::Replay)).await.unwrap();
                        }
                    }
                    projection.apply(&say(&TurnEvent::ReplayCaughtUp, crate::session::Delivery::Replay)).await.unwrap();
                    for event in &events[cut..] {
                        projection.apply(&say(event, crate::session::Delivery::Live)).await.unwrap();
                    }
                }
                projection.finish(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] }).await.unwrap();
                assert!(store.line(session).await.unwrap().unwrap_or_default().is_empty());
                let page = store.message_page(session, None, 100, crate::session_store::MessageOrder::OldestFirst).await.unwrap().unwrap();
                let rows: Vec<Value> = page.messages.iter().map(|row| json!([
                    row["id"], row["text"], row["content"].as_array().map(|content| content.iter().map(|part| part.get("text").or(part.get("id")).cloned()).collect::<Vec<_>>()),
                ])).collect();
                match &whole {
                    None => {
                        let at = rows.iter().position(|row| row[0] == "msg_sent").unwrap();
                        assert_eq!(rows.len(), 5, "{rows:?}");
                        assert_eq!(rows[at + 1][2][0], "On it.", "{rows:?}");
                        whole = Some(rows);
                    }
                    Some(whole) => assert_eq!(&rows, whole, "{says:?}, told again after {cut}"),
                }
            }
        }
    }

    /// A message goes between two sentences, and never into what reads as one piece.
    #[test]
    fn a_message_goes_above_the_sentence_under_way() {
        for (before, after, wanted) in [
            ("One. Two is", " long. Three.", "Two is long. Three."),
            ("One. Two.", " Three.", "Three."),
            ("One. Two.", "Three.", "Three."),
            ("One. Two. ", "Three.", "Three."),
            ("Look at main.", "rs first. Then this.", "Look at main.rs first. Then this."),
            ("It takes 3.", "5 s. Then this.", "It takes 3.5 s. Then this."),
            ("Only the start", " of it. Then this.", "Only the start of it. Then this."),
            ("A line\n\nAnother", " one.", "Another one."),
            ("It's built", "\n\nThe tests.", "The tests."),
            ("Wrapped over\ntwo lines", " here.", "Wrapped over\ntwo lines here."),
            ("Run it:\n\n```sh\nmake. Now", "\n```\n\nDone.", "```sh\nmake. Now\n```\n\nDone."),
            ("- One.\n- Two. And", " so on.\n\nThis.", "- Two. And so on.\n\nThis."),
            ("So:\n\n| a | b |\n|---|---|\n| 1. | 2", " |\n\nThis.", "| a | b |\n|---|---|\n| 1. | 2 |\n\nThis."),
            ("One. **Mind. This", " one.** Then.", "**Mind. This one.** Then."),
            ("できた。次は", "テスト。", "次はテスト。"),
            ("", "All of it.", "All of it."),
        ] {
            let text = format!("{before}{after}");
            assert_eq!(&text[sentence_start(&text, before.len())..], wanted, "{before:?} then {after:?}");
        }
    }

    /// A steer the agent never got to is told on the next conversation, whichever comes first: the
    /// turn ending with it missed, or its handoff noted as taken (a Stop just after its bytes went
    /// to Claude Code ends the turn before the box hears the handoff went through).
    #[tokio::test]
    async fn a_missed_steer_is_handed_over_even_when_its_handoff_is_heard_after_the_turn_ended() {
        for handoff_first in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let store = SessionStore::new(home.path().to_owned());
            let session = "ses_missedSteer";
            let mut input = input("msg_first");
            input.kind = TurnKind::Prompt(Prompt {
                id: input.id.clone(), text: "First task".into(), files: vec![], synthetic: false, card_answer: None,
            });
            let provider = input.model.provider.clone();
            store.create(json!({
                "id": session, "location": {"directory": home.path()},
                "model": {"providerID": provider, "id": input.model.id},
                "time": {"created": 1, "updated": 1}
            }).as_object().unwrap().clone()).await.unwrap();
            store.write_messages(session, vec![
                json!({"type":"user","id":input.id,"text":"First task","time":{"created":1}}),
            ]).await.unwrap();
            let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &input, None, None).await.unwrap();
            projection.apply(&EventEnvelope {
                position: None, delivery: crate::session::Delivery::Live,
                event: TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: "The first part.".into() },
            }).await.unwrap();
            // Long enough that ordinary history would be summarized.
            let paste = "The missed one. ".repeat(1400);
            // The handoff went through: its row written, noted as taken by this agent.
            let handoff = || async {
                store.write_messages(session, vec![
                    json!({"type":"user","id":"msg_missed","text":paste,"time":{"created":5}}),
                ]).await.unwrap();
                let provider = provider.clone();
                store.edit_line(session, move |line| {
                    line.note_seen_steer(&provider, "msg_missed");
                    ((), true)
                }).await.unwrap();
            };
            if handoff_first {
                handoff().await;
            }
            projection.apply(&EventEnvelope {
                position: None, delivery: crate::session::Delivery::Live,
                event: TurnEvent::Finished(TurnResult {
                    outcome: Outcome::Interrupted, took_prompt: true, missed: vec!["msg_missed".into()],
                }),
            }).await.unwrap();
            if !handoff_first {
                handoff().await;
            }
            store.write_messages(session, vec![
                json!({"type":"user","id":"msg_next","text":"Go on now","time":{"created":9}}),
            ]).await.unwrap();
            let told = store.handover(session, &provider, "msg_next", false, None).await.unwrap();
            let history = told.history.unwrap_or_default();
            assert_eq!(history.matches(&paste).count(), 1, "handoff first: {handoff_first}");
            assert!(!history.contains("First task"), "handoff first: {handoff_first}\n{history}");
        }
    }

    #[tokio::test]
    async fn recovering_an_agents_own_turn_doesnt_consume_an_unsent_request() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_recovered";
        let mut own = input("msg_own");
        let provider = own.model.provider.clone();
        store.create(json!({
            "id": session, "location": {"directory": home.path()},
            "model": {"providerID": provider, "id": own.model.id},
            "time": {"created": 1, "updated": 1}
        }).as_object().unwrap().clone()).await.unwrap();
        store.write_messages(session, vec![
            json!({"type":"user","id":"msg_first","text":"First task"}),
            json!({"type":"synthetic","id":own.id,"text":"Agent started","metadata":{"source":"agent"}}),
        ]).await.unwrap();
        let missed = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: vec![] };
        store.note_seen(session, &provider, "msg_first", "idle", &missed, None, PromptDelivery::Unsent).await.unwrap();
        own.kind = TurnKind::Recover { note: crate::hold::TurnNote {
            session: session.into(), from: 0, turn: Some(own.id.clone()),
            request: None, earlier: Vec::new(), sent_at: None, state: None, replay_gap: false,
        }};
        let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &own, None, None).await.unwrap();
        projection.finish(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] }).await.unwrap();
        let next = store.handover(session, &provider, "msg_next", false, None).await.unwrap();
        assert!(next.history.unwrap_or_default().contains("First task"));
    }

    /// A turn the agent began by itself (a background command it ran ended) is its own: its next
    /// message doesn't bring it its own replies as if another agent had written them. Another
    /// agent that takes the conversation over is told them, a message the agent missed in it is
    /// still told, and a subagent's turn leaves its parent's cursor as it was.
    #[tokio::test]
    async fn a_turn_the_agent_began_by_itself_is_seen_by_it_and_told_to_another_agent() {
        async fn turn(store: &SessionStore, session: &str, input: &TurnInput, words: &str, missed: Vec<String>, child: bool) {
            let mut projection = if child {
                Projection::start_child(store.clone(), session.into(), "build".into(), input).await.unwrap()
            } else {
                Projection::start(store.clone(), session.into(), "build".into(), input, None, None).await.unwrap()
            };
            let live = |event| EventEnvelope { position: None, delivery: crate::session::Delivery::Live, event };
            projection.apply(&live(TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: words.into() })).await.unwrap();
            projection.apply(&live(TurnEvent::Finished(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed }))).await.unwrap();
        }
        let user = |id: &str, text: &str| json!({"type":"user","id":id,"text":text,"time":{"created":1}});
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_ownTurn";
        let mut first = input("msg_first");
        first.kind = TurnKind::Prompt(Prompt { id: first.id.clone(), text: "First task".into(), files: vec![], synthetic: false, card_answer: None });
        let claude = first.model.provider.clone();
        store.create(json!({
            "id": session, "location": {"directory": home.path()},
            "model": {"providerID": claude, "id": first.model.id},
            "time": {"created": 1, "updated": 1}
        }).as_object().unwrap().clone()).await.unwrap();
        store.write_messages(session, vec![user(&first.id, "First task")]).await.unwrap();
        turn(&store, session, &first, "I started the build in the background.", vec![], false).await;
        // The build ended and the agent went on by itself.
        store.write_messages(session, vec![user("msg_own", "The background build finished.")]).await.unwrap();
        turn(&store, session, &input("msg_own"), "The build passed.", vec![], false).await;
        store.write_messages(session, vec![user("msg_next", "Go on now")]).await.unwrap();
        let told = store.handover(session, &claude, "msg_next", false, None).await.unwrap();
        assert_eq!(told.history, None, "its own replies again:\n{}", told.history.clone().unwrap_or_default());
        let other = store.handover(session, "codex", "msg_next", false, None).await.unwrap().history.unwrap_or_default();
        assert!(other.contains("The build passed."), "another agent is told its replies:\n{other}");

        // Another agent's reply it wasn't told, then a turn it began by itself (handed nothing)
        // that missed a message sent meanwhile: both are still told.
        store.write_messages(session, vec![
            json!({"type":"assistant","id":"msg_codex","model":{"providerID":"codex","id":"gpt-test"},
                "content":[{"type":"text","text":"Codex looked too."}],"time":{"created":2,"completed":3}}),
            user("msg_own2", "Another background command finished."),
        ]).await.unwrap();
        let mut own = input("msg_own2");
        own.kind = TurnKind::AgentStarted;
        let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &own, None, None).await.unwrap();
        let live = |event| EventEnvelope { position: None, delivery: crate::session::Delivery::Live, event };
        projection.apply(&live(TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: "Looking at it.".into() })).await.unwrap();
        store.write_messages(session, vec![user("msg_steer", "Skip the docs")]).await.unwrap();
        projection.apply(&live(TurnEvent::Finished(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec!["msg_steer".into()] }))).await.unwrap();
        store.write_messages(session, vec![user("msg_after", "And then?")]).await.unwrap();
        let told = store.handover(session, &claude, "msg_after", false, None).await.unwrap().history.unwrap_or_default();
        assert!(told.contains("Skip the docs"), "the missed message is told:\n{told}");
        assert!(told.contains("Codex looked too."), "what it wasn't told before its own turn is told:\n{told}");
        assert!(!told.contains("The build passed."), "not its earlier replies:\n{told}");

        // A subagent's turn, in its own conversation, leaves that conversation's cursor as it was.
        let child = "ses_ownTurnChild";
        store.create(json!({
            "id": child, "location": {"directory": home.path()},
            "model": {"providerID": claude, "id": first.model.id},
            "time": {"created": 1, "updated": 1}
        }).as_object().unwrap().clone()).await.unwrap();
        store.write_messages(child, vec![user("msg_task", "Look into the tests")]).await.unwrap();
        turn(&store, child, &input("msg_task"), "The tests are fine.", vec![], true).await;
        let agent: Value = serde_json::from_slice(&std::fs::read(home.path().join(child).join("agent.json")).unwrap_or_default()).unwrap_or(Value::Null);
        assert!(agent.pointer(&format!("/threads/{}/seen", crate::accounts::Provider::slot(&claude))).is_none(), "{agent}");
    }

    /// Another agent's conversation notes where the last turn that answered you ended, as the turn
    /// ends: your dot and your notification go by it.
    #[tokio::test]
    async fn a_turn_of_another_agents_conversation_notes_that_it_answered_you() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_started";
        store.create(json!({
            "id": session, "location": {"directory": home.path()}, "time": {"created": 1, "updated": 1},
            "metadata": {"kuvo": {"startedBy": "ses_lead"}}
        }).as_object().unwrap().clone()).await.unwrap();
        let mut noted = None;
        for (id, text, yours) in [
            ("msg_task", "[Message from Lead · ses_lead] Build it", false),
            ("msg_typed", "What did you change?", true),
            ("msg_more", "[Message from Lead · ses_lead] Now the docs", false),
        ] {
            store.write_messages(session, vec![json!({"type":"user","id":id,"text":text,"time":{"created":1}})]).await.unwrap();
            let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &input(id), None, None).await.unwrap();
            projection.apply(&EventEnvelope {
                position: None, delivery: crate::session::Delivery::Live,
                event: TurnEvent::Finished(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] }),
            }).await.unwrap();
            let rows = store.message_page(session, None, 1, crate::session_store::MessageOrder::NewestFirst).await.unwrap().unwrap().messages;
            if yours {
                noted = rows[0]["time"]["created"].as_u64();
                assert!(noted.is_some(), "{rows:?}");
            }
            let header = Value::Object(store.read(session).await.unwrap().unwrap().into_fields());
            assert_eq!(header["time"]["replied"].as_u64(), noted, "after {id}");
        }
    }

    /// The write that ends a turn says what stopped it, and a next one that ends well says no more of it.
    #[tokio::test]
    async fn a_failed_turns_header_says_what_stopped_it_as_it_ends() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        store.create(json!({
            "id": "ses_a", "location": {"directory": home.path()}, "time": {"created": 1, "updated": 1}, "metadata": {}
        }).as_object().unwrap().clone()).await.unwrap();
        let failed = |kind: &str, message: &str| Outcome::Failed(TurnError { kind: kind.into(), message: message.into(), status: None, limit: None });
        for (id, outcome, on) in [
            ("msg_a", failed("limit", "Usage limit reached"), Some("limit")),
            ("msg_b", failed("unknown", "It broke"), Some("error")),
            ("msg_c", Outcome::Succeeded, None),
        ] {
            let mut projection = Projection::start(store.clone(), "ses_a".into(), "build".into(), &input(id), None, None).await.unwrap();
            projection.finish(TurnResult { outcome, took_prompt: true, missed: vec![] }).await.unwrap();
            let header = Value::Object(store.read("ses_a").await.unwrap().unwrap().into_fields());
            assert!(header["time"]["idle"].is_u64());
            assert_eq!(header.get("stoppedOn").and_then(Value::as_str), on, "{id}");
        }
    }

    /// A turn has one end, however long its row and its header take to be written: a limit is over
    /// for its list row by the time the queue read from the end's row.
    #[tokio::test]
    async fn a_turns_header_ends_it_when_its_row_does() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        store.create(json!({
            "id": "ses_a", "location": {"directory": home.path()}, "time": {"created": 1, "updated": 1}, "metadata": {}
        }).as_object().unwrap().clone()).await.unwrap();
        let limit = TurnError { kind: "limit".into(), message: "Usage limit reached".into(), status: None, limit: None };
        for (id, outcome) in [("msg_a", Outcome::Failed(limit)), ("msg_b", Outcome::Succeeded), ("msg_c", Outcome::Interrupted)] {
            let mut projection = Projection::start(store.clone(), "ses_a".into(), "build".into(), &input(id), None, None).await.unwrap();
            cuts::SLOW_END.scope(std::time::Duration::from_millis(20), projection.finish(TurnResult { outcome, took_prompt: true, missed: vec![] }))
                .await.unwrap();
            let end = store.message_page("ses_a", None, 1, crate::session_store::MessageOrder::NewestFirst).await.unwrap().unwrap().messages.remove(0);
            assert_eq!(end["type"], "idle");
            let header = Value::Object(store.read("ses_a").await.unwrap().unwrap().into_fields());
            assert_eq!(header["time"]["idle"], end["time"]["created"], "{id}");
        }
    }

    /// A turn a group chat gave is the group's: it leaves your dot where your own turns put it.
    #[tokio::test]
    async fn a_group_chats_turn_is_no_news_of_the_conversation_itself() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let session = "ses_bot";
        store.create(json!({
            "id": session, "location": {"directory": home.path()}, "time": {"created": 1, "updated": 1}, "metadata": {}
        }).as_object().unwrap().clone()).await.unwrap();
        let grant = json!({"kuvo":{"groupChatGrant":{"grant":"g"}}});
        let result = json!({"kuvo":{"groupResult":{"result":"r"},"note":{"from":"Group Chat","line":"Launch"}}});
        let failed = || Outcome::Failed(TurnError { kind: "limit".into(), message: "Usage limit reached".into(), status: None, limit: None });
        let (mut news, mut last) = (None, 0);
        for (id, marks, outcome, is_news) in [
            ("msg_you", json!({}), Outcome::Succeeded, false),
            ("msg_group", grant.clone(), Outcome::Succeeded, false),
            ("msg_limited", grant, failed(), true),
            ("msg_on", json!({"kuvo":{"goesOn":true,"note":{"from":"Kuvo","line":""}}}), Outcome::Succeeded, false),
            ("msg_result", result, Outcome::Succeeded, true),
        ] {
            store.write_messages(session, vec![json!({"type":"user","id":id,"text":"Go","metadata":marks,"time":{"created":last + 1}})]).await.unwrap();
            let mut projection = Projection::start(store.clone(), session.into(), "build".into(), &input(id), None, None).await.unwrap();
            projection.apply(&EventEnvelope {
                position: None, delivery: crate::session::Delivery::Live,
                event: TurnEvent::Finished(TurnResult { outcome, took_prompt: true, missed: vec![] }),
            }).await.unwrap();
            let rows = store.message_page(session, None, 1, crate::session_store::MessageOrder::NewestFirst).await.unwrap().unwrap().messages;
            let ended = rows[0]["time"]["created"].as_u64().unwrap();
            if id == "msg_group" {
                news = Some(last);
            } else if is_news {
                news = Some(ended);
            }
            last = ended;
            let header = Value::Object(store.read(session).await.unwrap().unwrap().into_fields());
            assert_eq!(header["time"]["news"].as_u64(), news, "after {id}");
        }
    }

    #[tokio::test]
    async fn a_limit_before_the_first_step_keeps_its_original_model() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let mut input = input("first");
        input.model.provider = "cursor".into();
        let mut projection = Projection::start(store, "ses_bot".into(), "build".into(), &input, None, None).await.unwrap();
        let rows = projection.rows(&TurnEvent::Finished(TurnResult {
            outcome: Outcome::Failed(TurnError {
                kind: "limit".into(), message: "Usage limit reached".into(), status: None, limit: None,
            }),
            took_prompt: false, missed: vec![],
        }));
        assert_eq!(rows.last().unwrap()["error"]["model"]["providerID"], "cursor");
    }

    #[tokio::test]
    async fn a_refusal_before_any_step_keeps_the_account_on_each_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        for (id, model) in [("turn_first", "default"), ("turn_next", "opus")] {
            let mut input = input(id);
            input.model.id = model.into();
            let mut projection = Projection::start(store.clone(), "ses_bot".into(), "build".into(), &input, None, None).await.unwrap();
            let rows = projection.rows(&TurnEvent::Finished(TurnResult {
                outcome: Outcome::Failed(TurnError::billing(Some("billing_error"), None, "").unwrap()),
                took_prompt: true,
                missed: vec![],
            }));
            let end = rows.last().unwrap();
            assert_eq!(end["error"]["type"], "provider.billing");
            assert_eq!(end["error"]["model"]["providerID"], input.model.provider);
            assert_eq!(end["error"]["model"]["id"], model);
            // (A limit told only by its kind too: the queue waits at that model's.)
            let rows = projection.rows(&TurnEvent::Finished(TurnResult {
                outcome: Outcome::Failed(TurnError { kind: "provider.rate-limit".into(), message: String::new(), status: None, limit: None }),
                took_prompt: true,
                missed: vec![],
            }));
            assert_eq!(rows.last().unwrap()["error"]["model"]["id"], model);
        }
    }

    pub(super) fn input(id: &str) -> TurnInput {
        TurnInput {
            id: id.into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef {
                provider: "claude-code@a1".into(),
                id: "default".into(),
                variant: None,
            },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        }
    }

    /// #5166: thinking is over once anything follows it in its step, or its step ends, for every
    /// agent's way of telling it (keyed blocks or not); words never get an end of their own.
    #[tokio::test]
    async fn thinking_ends_as_the_next_part_starts_or_its_step_ends_and_words_never_do() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let mut projection = Projection::start(
            store,
            "ses_thinking".into(),
            "build".into(),
            &input("turn_thinking"),
            None,
            None,
        )
        .await
        .unwrap();
        let think = |block: Option<&str>, delta: &str| TurnEvent::TextDelta {
            kind: TextKind::Reasoning,
            block: block.map(str::to_owned),
            delta: delta.into(),
        };
        let say = |delta: &str| TurnEvent::TextDelta {
            kind: TextKind::Text,
            block: None,
            delta: delta.into(),
        };
        let ended = |step: &Value, at: usize| !step["content"][at]["time"]["completed"].is_null();
        let last = |rows: Vec<Value>| rows.into_iter().last().unwrap();
        // Unkeyed (ACP agents, Cursor): still thinking while it streams, done once its words start.
        projection.rows(&TurnEvent::StepStarted { model: None });
        let step = last(projection.rows(&think(None, "Weighing")));
        assert!(
            !ended(&step, 0),
            "thinking that's still streaming is under way"
        );
        let step = last(projection.rows(&think(None, " it.")));
        assert!(!ended(&step, 0));
        let step = last(projection.rows(&say("The answer.")));
        assert!(ended(&step, 0), "{step}");
        assert!(!ended(&step, 1), "words have no end of their own: {step}");
        // Keyed (Claude Code, Codex, OpenCode), a tool after it: done as the tool starts.
        let step = last(projection.rows(&think(Some("m:2"), "Now the wake-up.")));
        assert!(!ended(&step, 2));
        let tool = TurnEvent::Tool {
            id: "call_1".into(),
            name: "shell".into(),
            state: ToolState::Running {
                input: json!({ "command": "date" }),
            },
            metadata: Map::new(),
        };
        let step = last(projection.rows(&tool));
        assert!(ended(&step, 2), "{step}");
        // Thinking last in its step: done as the step ends.
        projection.rows(&TurnEvent::StepStarted { model: None });
        let step = last(projection.rows(&think(Some("n:0"), "Last thought.")));
        assert!(!ended(&step, 0));
        let step = last(projection.rows(&TurnEvent::StepEnded {
            usage: None,
            finish: Some("stop".into()),
            error: None,
        }));
        assert!(ended(&step, 0), "{step}");
    }

    #[tokio::test]
    async fn a_summary_started_by_kuvo_at_the_limit_is_stored_as_automatic() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        for (automatic, reason) in [(true, "auto"), (false, "manual")] {
            let session = format!("ses_summary_{reason}");
            store
                .create(
                    json!({
                        "id": session,
                        "location": {"directory": home.path()},
                        "model": {"providerID": "claude-code@a1", "id": "default"},
                        "time": {"created": 1, "updated": 1}
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                )
                .await
                .unwrap();
            let mut turn = input(&format!("turn_{reason}"));
            turn.kind = TurnKind::Compact { automatic };
            let mut projection = Projection::start(
                store.clone(),
                session.clone(),
                "build".into(),
                &turn,
                None,
                None,
            )
            .await
            .unwrap();
            projection
                .finish(TurnResult {
                    outcome: Outcome::Succeeded,
                    took_prompt: true,
                    missed: vec![],
                })
                .await
                .unwrap();
            let rows = store
                .message_page(
                    &session,
                    None,
                    50,
                    crate::session_store::MessageOrder::OldestFirst,
                )
                .await
                .unwrap()
                .map(|page| page.messages)
                .unwrap_or_default();
            let summary = rows
                .iter()
                .find(|row| row["type"] == "compaction" && row["id"] == turn.id.as_str())
                .unwrap();
            assert_eq!(summary["reason"], reason);
            assert_eq!(summary["status"], "completed");
        }
    }

    #[tokio::test]
    async fn the_plan_limits_a_turn_hears_go_to_the_ring_for_its_account_and_write_nothing() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().to_owned());
        let input = input("turn_limits");
        let ring = Arc::new(Ring::default());
        let mut projection = Projection::start(
            store,
            "ses_limits".into(),
            "build".into(),
            &input,
            None,
            None,
        )
        .await
        .unwrap()
        .with_limits(ring.clone());
        let reading = PlanLimitReading {
            windows: vec![LimitWindow {
                id: "five_hour".into(),
                used: 0.3,
                minutes: Some(300),
                resets_at: None,
                model: None,
            }],
            sign_in: Some("ddfa9296fabdbb7b".into()),
        };
        assert!(
            projection
                .rows(&TurnEvent::PlanLimit(reading.clone()))
                .is_empty()
        );
        assert_eq!(
            *ring.0.lock().unwrap(),
            [("claude-code@a1".to_owned(), reading)]
        );
    }
}
