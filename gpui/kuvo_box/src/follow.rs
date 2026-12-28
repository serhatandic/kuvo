//! Following a box as it changes: its session lists, one conversation, and the rest of what a
//! view draws. Each follow is a topic on the box's one line ([`crate::line`]), which hands what
//! it says to an [`async_channel`] receiver, which a GPUI view awaits on its executor and a
//! command-line tool reads with `next_blocking`. Only the latest is kept (a conversation keeps the
//! newest two, so a read answering after a streamed update can't erase it): a view that reads late
//! gets the state now, never a backlog. A refusal of a conversation's events can follow that
//! state. Dropping the [`Follow`] (or calling [`Follow::stop`]) ends it.
//!
//! A dropped connection is never handed on: the line opens again and the box sends what was
//! missed, so a view keeps the last state it received. Only what the box itself turns down is.

use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::client::{BoxClient, read_value};
use crate::error::{Error, Refusal};
use crate::queue::Reading;
use crate::gate::Gate;
use crate::line::{Said, Watch};
use crate::messages::{self, Applied, Conversation, Message, Page, ReadParts, Where};
use crate::parts::Parts;
use crate::sessions::{self, Line, Listing};
use crate::transport::Request;

/// How long a follow waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// After a read fails, before trying again; doubled each time, up to `most`.
    pub retry_after: Duration,
    pub most: Duration,
    /// How often a conversation on a box that can't keep a stream (a one-shot `box route` over SSH)
    /// is read again.
    pub conversation_again: Duration,
    /// How often a box held for its update is asked again whether it has it.
    pub held_again: Duration,
    /// A conversation's reads that fail only say so after failing this long: a slow or restarting
    /// box isn't shown as gone (PROTOCOL.md, "The line").
    pub silent_after: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            retry_after: Duration::from_secs(1),
            most: Duration::from_secs(30),
            conversation_again: Duration::from_secs(5),
            held_again: Duration::from_secs(10),
            silent_after: Duration::from_secs(30),
        }
    }
}

/// What a session lists' follow says.
#[derive(Debug, Clone, PartialEq)]
pub enum ListUpdate {
    /// The list as it is now.
    Listing(Listing),
    /// The box can't read its engine yet (`503`): its lists wait ("Loading sessions"), saying why.
    Waiting(String),
    /// The box is older than this client needs, and waits for its update. It's asked again now
    /// and then, and the list follows once it has updated.
    Held { missing: Vec<String> },
    /// The box turned it down, or what it said couldn't be read.
    Failed(Error),
}

/// What a conversation's follow says.
#[derive(Debug, Clone, PartialEq)]
pub enum ConversationUpdate {
    /// The conversation as it is now.
    Conversation(Conversation),
    /// Reading it has failed for a while (or the box turned it down); it's tried again.
    Failed(Error),
    /// The setup no longer knows it: the follow ends.
    Gone(Refusal),
    /// The messages before those shown couldn't be read; the conversation goes on, and they can be
    /// asked for again.
    EarlierFailed(Error),
}

/// Something followed. Ends when dropped.
pub struct Follow<T> {
    updates: async_channel::Receiver<T>,
    stop: Arc<Stop>,
    /// What a conversation's reader is asked for.
    wants: Option<Arc<Wants>>,
}

impl Follow<ConversationUpdate> {
    /// A complete queue lost a row without a delivery event. Reuse the
    /// reader's page revision and any read already started after that list.
    pub fn confirm_after(&self, since: Reading) {
        if let Some(wants) = &self.wants {
            wants.change(|wanted| {
                if !wanted.hidden && wanted.started.is_none_or(|start| start <= since) {
                    wanted.again = true;
                }
            });
        }
    }

    /// Stop requesting content while retaining the exact page, parts and scrollback.
    pub fn set_visible(&self, visible: bool) {
        if let Some(wants) = &self.wants {
            wants.change(|wanted| wanted.hidden = !visible);
        }
    }

    /// Resume without asking for anything extra. If the reader never parked
    /// (it was busy when the window returned), it missed nothing and won't
    /// do a catch-up read. Otherwise its usual first read joins the feeds.
    pub fn resume(&self, failure: async_channel::Sender<()>) -> bool {
        let mut still_live = false;
        if let Some(wants) = &self.wants {
            wants.change(|wanted| {
                still_live = wanted.following;
                wanted.failure = Some(failure);
                wanted.hidden = false;
            });
        }
        still_live
    }

    /// Reads the messages before those shown (as you scroll up), and puts them ahead of them: the
    /// conversation that follows has them, and `earlier` says whether there are more.
    pub fn load_earlier(&self) {
        if let Some(wants) = &self.wants {
            wants.earlier();
        }
    }

    /// Reads the conversation beside this follow, once that has found where it is.
    pub fn reader(&self) -> Option<messages::Reader> {
        self.wants.as_ref()?.reader.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Puts `stretch` ahead of the newest messages, which it was read on to: the conversation that
    /// follows has them all. (Nothing, where they don't meet any more.)
    pub fn join(&self, stretch: messages::Conversation) {
        if let Some(wants) = &self.wants {
            wants.change(|wanted| wanted.join = Some(Box::new(stretch)));
        }
    }

    /// Lets go of the messages well before `message`.
    pub fn keep_from(&self, message: &str) {
        if let Some(wants) = &self.wants {
            wants.change(|wanted| wanted.keep = Some(message.to_owned()));
        }
    }

    /// Says the conversation as it is now again.
    pub fn say_again(&self) {
        if let Some(wants) = &self.wants {
            wants.change(|wanted| wanted.say = true);
        }
    }
}

impl<T> Follow<T> {
    /// What it sees, the latest of it.
    pub fn updates(&self) -> &async_channel::Receiver<T> {
        &self.updates
    }

    /// The next update, waiting for it (for a thread that isn't a UI's); none once it's ended.
    pub fn next_blocking(&self) -> Option<T> {
        self.updates.recv_blocking().ok()
    }

    /// Ends it.
    pub fn stop(&self) {
        self.stop.stop();
    }
}

impl<T> Drop for Follow<T> {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

/// Ending a follow from any thread: wakes its waits and ends its topics on the line.
#[derive(Default)]
struct Stop {
    stopped: Mutex<bool>,
    woken: Condvar,
    /// What else wakes as it ends (a reader waiting to be asked).
    wakes: Mutex<Vec<Arc<Wants>>>,
    /// Its topics on the line.
    watches: Mutex<Vec<Watch>>,
}

impl Stop {
    fn stop(&self) {
        *self.stopped.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
        self.woken.notify_all();
        let watches = std::mem::take(&mut *self.watches.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        drop(watches);
        for wants in self.wakes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter() {
            wants.close();
        }
    }

    fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Waits `time`, or until stopped: whether it's stopped.
    fn wait(&self, time: Duration) -> bool {
        let stopped = self.stopped.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (stopped, _) = self.woken.wait_timeout_while(stopped, time, |stopped| !*stopped).unwrap_or_else(|poisoned| poisoned.into_inner());
        *stopped
    }

    /// Keeps `watch` until it's stopped (at once, when it is already).
    fn keep(&self, watch: Watch) {
        let mut watches = self.watches.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.is_stopped() {
            drop(watches);
            drop(watch);
            return;
        }
        watches.push(watch);
    }
}

/// What a conversation's reader is asked for: its newest messages again, earlier ones, or to end;
/// and, on a box that can't keep a stream, to read the newest again on a timer. Asked again while
/// it reads, it reads once more after.
#[derive(Default)]
struct Wants {
    state: Mutex<Wanted>,
    woken: Condvar,
    /// Where it was found.
    reader: Mutex<Option<messages::Reader>>,
}

#[derive(Default)]
struct Wanted {
    hidden: bool,
    following: bool,
    failure: Option<async_channel::Sender<()>>,
    /// A stretch to go on from, the first message to keep those near of, and to say it all again.
    join: Option<Box<Conversation>>,
    keep: Option<String>,
    say: bool,
    again: bool,
    started: Option<Reading>,
    check_turn: bool,
    earlier: bool,
    closed: bool,
    /// How often the newest is read again with nothing asking, and when it's next due.
    timer: Option<Duration>,
    due: Option<Instant>,
}

impl Wants {
    fn change(&self, change: impl FnOnce(&mut Wanted)) {
        change(&mut self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        self.woken.notify_all();
    }

    fn visible(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let wanted = self.woken.wait_while(state, |wanted| wanted.hidden && !wanted.closed)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !wanted.closed
    }

    fn again(&self) {
        self.change(|wanted| wanted.again = true);
    }

    fn begin_read(&self) -> Reading {
        let mut wanted = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let start = Reading::start();
        wanted.started = Some(start);
        // Also covers requests made between next() and starting this read.
        wanted.again = false;
        start
    }

    fn failed(&self) {
        let mut wanted = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(release) = wanted.failure.take() {
            let _ = release.try_send(());
        }
    }

    fn earlier(&self) {
        self.change(|wanted| wanted.earlier = true);
    }

    fn close(&self) {
        self.change(|wanted| wanted.closed = true);
    }

    /// The newest read again in `after`, unless something asks for it sooner.
    fn again_in(&self, after: Duration) {
        self.change(|wanted| {
            let at = Instant::now() + after;
            wanted.due = Some(wanted.due.map_or(at, |due| due.min(at)));
        });
    }

    /// Reads on a timer from now on (`every`): only on a box that can't keep a stream.
    fn read_every(&self, every: Duration) {
        self.change(|wanted| {
            wanted.timer = Some(every);
            wanted.due = Some(Instant::now() + every);
        });
    }

    /// What's wanted (the newest again, earlier ones), waiting for it, or for the timer to come
    /// due; none once it's ended.
    fn next(&self) -> Option<(bool, bool, bool)> {
        let mut wanted = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if wanted.closed || wanted.hidden {
                wanted.following = false;
                return None;
            }
            let due = wanted.due.is_some_and(|due| Instant::now() >= due);
            if wanted.again || wanted.earlier || due || wanted.check_turn || wanted.join.is_some() || wanted.keep.is_some() || wanted.say {
                let asked = (wanted.again || due, wanted.earlier, wanted.check_turn);
                wanted.check_turn = false;
                (wanted.again, wanted.earlier) = (false, false);
                if asked.0 {
                    wanted.due = wanted.timer.map(|every| Instant::now() + every);
                }
                return Some(asked);
            }
            wanted = match wanted.due {
                Some(due) => self.woken.wait_timeout(wanted, due.saturating_duration_since(Instant::now())).unwrap_or_else(|poisoned| poisoned.into_inner()).0,
                None => self.woken.wait(wanted).unwrap_or_else(|poisoned| poisoned.into_inner()),
            };
        }
    }
}

/// Waits after failures, longer each time.
struct Backoff {
    timing: Timing,
    next: Duration,
}

impl Backoff {
    fn new(timing: Timing) -> Backoff {
        Backoff { timing, next: timing.retry_after }
    }
    fn reset(&mut self) {
        self.next = self.timing.retry_after;
    }
    /// Waits, then waits longer next time: whether it's stopped meanwhile.
    fn wait(&mut self, stop: &Stop) -> bool {
        let now = self.delay();
        stop.wait(now)
    }

    /// How long to wait now; longer next time.
    fn delay(&mut self) -> Duration {
        let now = self.next;
        self.next = (self.next * 2).min(self.timing.most).max(self.timing.retry_after);
        now
    }
}

/// Failures said only once they've gone on a while (`silent_after`): a box that's slow, busy or
/// starting again isn't shown as gone; one the box turns down is said at once.
struct Patience {
    after: Duration,
    since: Option<Instant>,
}

impl Patience {
    fn new(timing: Timing) -> Patience {
        Patience { after: timing.silent_after, since: None }
    }
    fn came(&mut self) {
        self.since = None;
    }
    /// Whether this failure is said now.
    fn says(&mut self, error: &Error) -> bool {
        let since = *self.since.get_or_insert_with(Instant::now);
        !matches!(error, Error::Unreachable(_) | Error::NotRunning(_)) || since.elapsed() >= self.after
    }
}

/// Hands on the latest update, in place of one not taken yet.
struct Latest<T> {
    sender: async_channel::Sender<T>,
    taken: async_channel::Receiver<T>,
}

impl<T> Clone for Latest<T> {
    fn clone(&self) -> Self {
        Latest { sender: self.sender.clone(), taken: self.taken.clone() }
    }
}

impl<T> Latest<T> {
    fn put(&self, update: T) {
        let mut update = update;
        loop {
            match self.sender.try_send(update) {
                Ok(()) | Err(async_channel::TrySendError::Closed(_)) => return,
                Err(async_channel::TrySendError::Full(back)) => {
                    let _ = self.taken.try_recv();
                    update = back;
                }
            }
        }
    }

    /// Ends the channel, so a reader waiting on it hears so (its own copy of the receiver would
    /// keep it open).
    fn close(&self) {
        self.sender.close();
    }
}

/// A read and the line can both publish. The channel holds two updates, so a read that answers
/// after a streamed update leaves that update for the reader instead of erasing it; the line's
/// refusal takes the second slot beside the conversation it follows.
#[derive(Clone)]
struct ConversationUpdates {
    latest: Latest<ConversationUpdate>,
    last_was_conversation: Arc<Mutex<bool>>,
}

impl ConversationUpdates {
    fn put(&self, update: ConversationUpdate) {
        let mut conversation = self.last_was_conversation.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.latest.sender.is_closed() {
            return;
        }
        let is_conversation = matches!(update, ConversationUpdate::Conversation(_));
        *conversation = is_conversation;
        let gone = matches!(update, ConversationUpdate::Gone(_));
        if is_conversation {
            // A new read supersedes an unread failure, as it did before; keep any unread
            // conversation updates so a slow read can't erase one streamed meanwhile (at most two
            // remain: the newest streamed and this read).
            let mut kept = Vec::new();
            while let Ok(old) = self.latest.taken.try_recv() {
                if matches!(old, ConversationUpdate::Conversation(_)) {
                    kept.push(old);
                }
            }
            for old in kept {
                self.latest.put(old);
            }
        }
        self.latest.put(update);
        if gone {
            self.latest.close();
        }
    }

    fn events_refused(&self, refusal: Refusal) {
        let mut conversation = self.last_was_conversation.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.latest.sender.is_closed() {
            return;
        }
        if self.latest.sender.is_full() {
            // Keep the newest conversation + its refusal. If the last update was already a
            // refusal, this one has no room and the earlier refusal stays.
            if !*conversation {
                return;
            }
            let _ = self.latest.taken.try_recv();
        } else if !*conversation {
            let _ = self.latest.taken.try_recv();
        }
        *conversation = false;
        let _ = self.latest.sender.try_send(ConversationUpdate::Failed(Error::Refused(refusal)));
    }
}

fn spawn<T: Send + 'static>(name: &str, capacity: usize, run: impl FnOnce(&Latest<T>, Arc<Stop>) + Send + 'static) -> Follow<T> {
    let (sender, updates) = async_channel::bounded(capacity);
    let latest = Latest { sender, taken: updates.clone() };
    let stop = Arc::new(Stop::default());
    let theirs = stop.clone();
    let started = thread::Builder::new().name(name.into()).spawn(move || {
        run(&latest, theirs.clone());
        // (Its topics go with it: nothing more is said.)
        theirs.stop();
        latest.close();
    });
    if started.is_err() {
        updates.close();
    }
    Follow { updates, stop, wants: None }
}

/// A follow with no thread of its own: what its topics say is handed on as it comes.
fn on_line<T: Send + 'static>(watch: impl FnOnce(Latest<T>) -> Watch) -> Follow<T> {
    let (sender, updates) = async_channel::bounded(1);
    let latest = Latest { sender, taken: updates.clone() };
    let stop = Arc::new(Stop::default());
    stop.keep(watch(latest));
    Follow { updates, stop, wants: None }
}

impl BoxClient {
    /// Follows the box's session lists on the line, across the setup where the box supports it.
    pub fn follow_sessions(&self, timing: Timing) -> Follow<ListUpdate> {
        let client = self.clone();
        spawn("kuvo-box sessions", 1, move |latest, stop| follow_sessions(client, timing, latest, &stop))
    }

    /// Follows one conversation: its messages now, the words it streams as they come, and its
    /// messages read again as each step, tool call or turn ends.
    pub fn follow_conversation(&self, session: &str, timing: Timing) -> Follow<ConversationUpdate> {
        self.follow_conversation_on(session, None, timing)
    }

    /// On the owning computer, only for a command marked outputDeferred.
    /// The line applies every change even if the view skips a frame.
    pub fn follow_step_output(&self, session: &str, row: &str, call: &str) -> Follow<Followed<(String, bool)>> {
        use crate::paths::query_value;
        let route = format!("kuvo/agents/api/event?session={}&step={}&call={}",
            query_value(session), query_value(row), query_value(call));
        let line = self.line();
        let last = Mutex::new(String::new());
        on_line(move |latest| line.watch(route, move |said| match said {
            Said::Data(event) if event["type"] == "output" => {
                let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                match kuvo_wire::page::output::apply(&last, &event["data"]) {
                    Some(text) => {
                        *last = text.clone();
                        latest.put(Followed::Now((text, event["data"]["done"] == true)));
                    }
                    None => latest.put(Followed::Failed(Error::Unreadable)),
                }
            }
            Said::Data(event) if event["type"] == "output.unavailable" => latest.put(Followed::Failed(Error::Unreadable)),
            Said::Refused(refusal) => latest.put(Followed::Failed(Error::Refused(refusal))),
            _ => {}
        }))
    }

    /// Carry the computer from the start or sidebar row through the nearest box's open.
    pub fn follow_conversation_on(&self, session: &str, computer: Option<&str>, timing: Timing) -> Follow<ConversationUpdate> {
        let computer = computer.map(str::to_owned);
        let client = self.clone();
        let session = session.to_owned();
        let wants = Arc::new(Wants::default());
        let theirs = wants.clone();
        let mut follow = spawn("kuvo-box conversation", 2, move |latest, stop| {
            stop.wakes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(theirs.clone());
            // (Stopped before it started: it ends at once.)
            if stop.is_stopped() {
                return;
            }
            let updates = ConversationUpdates { latest: latest.clone(), last_was_conversation: Arc::default() };
            follow_conversation(client, session, computer.as_deref(), timing, &updates, &stop, &theirs);
        });
        follow.wants = Some(wants);
        follow
    }
}

fn follow_sessions(client: BoxClient, timing: Timing, latest: &Latest<ListUpdate>, stop: &Stop) {
    // (A box that says it's held for this client shows its update, not its sessions: its list
    // waits, and what it is is read again in a while, to let it go once it's updated.)
    loop {
        if stop.is_stopped() {
            return;
        }
        if client.current_gate() == Gate::Unknown {
            let _ = client.connect();
        }
        let Gate::Held { missing } = client.gate() else { break };
        latest.put(ListUpdate::Held { missing });
        if stop.wait(timing.held_again) {
            return;
        }
        let _ = client.connect();
    }
    // The list as last taken, and whether the next good line is handed on even if unchanged.
    let listing = Arc::new(Mutex::new((Listing::new(), true)));
    // (Only what changed comes, not every session again. A box from before `changes=rows` reads
    // the route without it and says the whole list on every line, each `full`: taken whole.)
    let route_for = |merged, by_bots| if merged { sessions::merged_changes_route(by_bots) } else { sessions::events_route(None) };
    let route = route_for(client.advertised(sessions::MERGED_SESSIONS), client.advertised(sessions::BY_BOTS));
    let unconfirmed = client.gate() == Gate::Unknown;
    let box_ = client.clone();
    let theirs = latest.clone();
    let asked = Request::get(route.clone());
    let watch = client.line().watch_negotiated(route, unconfirmed, move || {
        box_.connect().ok().map(|info| route_for(info.has(sessions::MERGED_SESSIONS), info.has(sessions::BY_BOTS)))
    }, move |said| {
        let mut now = listing.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match said {
            Said::Data(value) => match read_value::<Line>(&asked, &value)
                .and_then(|line| line.check_start(client.advertised(sessions::LIST_START)))
            {
                Ok(line) => {
                    if now.0.take(line) || now.1 {
                        now.1 = false;
                        theirs.put(ListUpdate::Listing(now.0.clone()));
                    }
                }
                Err(error) => {
                    now.1 = true;
                    theirs.put(ListUpdate::Failed(error));
                }
            },
            Said::Refused(refusal) => {
                now.1 = true;
                theirs.put(if refusal.status == 503 { ListUpdate::Waiting(refusal.message) } else { ListUpdate::Failed(Error::Refused(refusal)) });
            }
            // (The next line is the whole list.)
            Said::Fresh | Said::Gap => now.1 = true,
        }
    });
    stop.keep(watch);
    while !stop.wait(Duration::from_secs(3600)) {}
}

/// How many conversations' last copies a client keeps.
const SHOWN_LATELY: usize = 8;
/// A copy read further back than this many messages isn't kept (it's read again as it opens).
const MOST_KEPT_MESSAGES: usize = 500;

/// The conversations followed lately on a box, each as it showed last (the latest last): one
/// opened again shows that at once, and its follow goes on from it as its box is read again. What
/// was drawn, kept to draw again: whether it runs, or its computer is away, is left for its box to
/// say again.
#[derive(Default)]
pub(crate) struct ShownLately(Mutex<Vec<Conversation>>);

impl ShownLately {
    fn get(&self, session: &str) -> Option<Conversation> {
        let kept = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        kept.iter().find(|conversation| conversation.session == session).cloned()
    }

    fn keep(&self, conversation: &Conversation) {
        let mut kept = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        kept.retain(|each| each.session != conversation.session);
        if conversation.messages.len() > MOST_KEPT_MESSAGES {
            return;
        }
        if kept.len() == SHOWN_LATELY {
            kept.remove(0);
        }
        let mut copy = conversation.clone();
        copy.cached = true;
        copy.running = false;
        copy.turn = None;
        copy.away = None;
        copy.wake = None;
        copy.project = None;
        copy.landing = None;
        kept.push(copy);
    }

    fn forget(&self, session: &str) {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|each| each.session != session);
    }
}

/// A followed conversation: what's shown, and while a read is on its way, the events that came
/// meanwhile (to apply again on top of it).
struct Shown {
    conversation: Conversation,
    during: Option<Vec<Value>>,
    reconnecting: Option<ReconnectAnchor>,
    /// The parts read of its messages from before, kept here (not in each copy handed on).
    parts: ReadParts,
    /// Whether its computer has answered a read since it was shown: a last copy then only says
    /// it's away, leaving what was shown as it is.
    live: bool,
    /// Its events refused since they last came (another computer's: it isn't answering). The box
    /// says a refusal once, so while they don't come it's read again in a while all the same, even
    /// after a read that shows it: the next may say it's away.
    unheard: bool,
    /// Its box said it's somewhere else now: it's read where it was, as before, not opened again.
    moved: bool,
    /// The newest page as last read, so its box sends only what changed since.
    page: Option<Arc<kuvo_wire::page::Page>>,
    streamed: kuvo_wire::page::Turn,
    finished: Option<kuvo_wire::page::Words>,
}

/// The transcript boundary at disconnect, before a new feed can add messages.
struct ReconnectAnchor {
    ids: HashSet<String>,
    oldest: f64,
}

impl Shown {
    fn disconnected(&mut self) {
        if self.reconnecting.is_some() {
            return;
        }
        let messages = &self.conversation.messages;
        if let Some(oldest) = messages.iter().map(Message::created).filter(|created| *created > 0.0).reduce(f64::min) {
            self.reconnecting = Some(ReconnectAnchor {
                ids: messages.iter().map(|message| message.id().to_owned()).collect(),
                oldest,
            });
        }
    }
}

/// How many of a conversation's newest messages a follow reads.
const READ: usize = 100;

fn earlier_page(client: &BoxClient, location: &messages::Location, place: Where, session: &str, cursor: &str) -> crate::Result<(Vec<Message>, Option<String>)> {
    let page: Page = client.get(&client.page_route(location.message_route(session, messages::earlier_route(place, session, cursor, READ))))?;
    let earlier = page.earlier(READ);
    Ok((page.data, earlier))
}

/// Join the loaded history before the resumed page can move the viewport.
/// A broken cursor still leaves the newest page and an earlier-page retry.
fn read_gap(client: &BoxClient, location: &messages::Location, shown: &Mutex<Shown>, known: ReconnectAnchor, before: Vec<Message>, earlier: Option<String>) -> crate::Result<()> {
    let (session, place, mut previous, mut created) = {
        let now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let chat = &now.conversation;
        (chat.session.clone(), chat.place, chat.earlier.clone(), chat.messages.first().map_or(0.0, Message::created))
    };
    let mut gap = Vec::new();
    let mut seen = HashSet::new();
    while created >= known.oldest && let Some(cursor) = previous.take().filter(|cursor| seen.insert(cursor.clone())) {
        let (older, next) = earlier_page(client, location, place, &session, &cursor)?;
        let reaches = older.iter().any(|message| known.ids.contains(message.id()));
        created = older.last().map_or(f64::NEG_INFINITY, Message::created);
        gap.extend(older);
        if reaches {
            // Keep previously loaded pages before the overlap, never the old
            // tail (an edit may have replaced it).
            let prefix = if next.is_some() {
                let read: HashSet<_> = gap.iter().map(Message::id).collect();
                before.iter().take_while(|old| !read.contains(old.id())).count()
            } else {
                0
            };
            let cursor = if prefix > 0 { earlier } else { next };
            gap.extend(before.into_iter().take(prefix).rev());
            add_earlier(client, location, shown, gap, cursor);
            return Ok(());
        }
        previous = next;
    }
    Ok(())
}

/// A combined open can fail on the runtime lookup even though the peer
/// can already supply its page. Keep both kinds of answer from that read.
fn peer_page(client: &BoxClient, session: &str, computer: Option<&str>) -> Option<(messages::Location, Page)> {
    let location = client.where_is_on(session, computer).ok()?;
    if !matches!(location, messages::Location::Peer { .. }) {
        return None;
    }
    // The owner picks the runtime for a peer page.
    let page = client.conversation_page(session, &location, Where::Engine, READ).ok()?;
    Some((location, page))
}

/// What `page`, the last copy kept of another computer's conversation while it's away, shows.
fn away_copy(session: &str, page: Page) -> Conversation {
    let mut conversation = Conversation::new(session, Where::Engine);
    conversation.cached = true;
    conversation.away = page.away.clone();
    conversation.wake = page.wake.clone();
    conversation.project = page.project.clone();
    conversation.landing = page.landing.clone();
    conversation.catch_up(page.data, None, &[], Some(false));
    conversation
}

/// `session` read at once, as a follow first reads it (for shots and tests): another computer's
/// through its nearest box, which answers its last copy while that computer is away.
pub fn read_at_once(client: &BoxClient, session: &str) -> crate::Result<Conversation> {
    let started = Reading::start();
    let location = client.where_is(session)?;
    let runtime = match client.conversation_runtime(session, &location) {
        Ok(runtime) => runtime,
        Err(error) => {
            return peer_page(client, session, None)
                .filter(|(_, page)| page.away.is_some())
                .map(|(_, page)| away_copy(session, page))
                .ok_or(error);
        }
    };
    let place = runtime.place;
    let page = client.conversation_page(session, &location, place, READ)?;
    let mut conversation = Conversation::new(session, place);
    conversation.project = page.project.clone();
    conversation.landing = page.landing.clone();
    if page.away.is_some() {
        conversation.cached = true;
        conversation.away = page.away.clone();
        conversation.wake = page.wake.clone();
        conversation.catch_up(page.data, None, &[], Some(false));
    } else {
        let earlier = page.earlier(READ);
        // (Where it's here, only its runtime says which turn it's in.)
        let asks = runtime.run.running && runtime.run.turn.is_none();
        let run = asks.then(|| runtime_run(client, &location, place, session)).flatten().unwrap_or(runtime.run);
        conversation.catch_up(page.data, earlier, &[], Some(run));
        conversation.page_read = Some(started);
    }
    Ok(conversation)
}

/// What a read made of the conversation.
enum Read {
    Shown,
    /// Its computer isn't answering: the last copy its nearest box kept is shown, and it's read
    /// again in a while.
    Away,
    /// The setup no longer knows it: the follow ends.
    Gone,
    Failed(Error),
}

enum Opening {
    Together(messages::Opened),
    Separate(Page, messages::Run),
}

/// Show the page with events received during the read, under the same lock.
/// Use the opening answer when the computer already supplied its page.
fn read_with(client: &BoxClient, location: &messages::Location, shown: &Mutex<Shown>, latest: &ConversationUpdates, opened: Option<Opening>, started: Reading) -> Read {
    let (session, place, known, moved, had, words) = {
        let mut now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        now.during = Some(Vec::new());
        (now.conversation.session.clone(), now.conversation.place, now.reconnecting.take(), now.moved, now.page.clone(), now.finished.take().unwrap_or_default())
    };
    // Where its box opens it in one answer, its page comes with whether it runs and its parts.
    // (One that moved since is read where it was, as before: its box there says where it went.)
    let computer = match location {
        messages::Location::Peer { on } => Some(on.id.as_str()),
        messages::Location::Here(_) => None,
    };
    let opened = match opened {
        Some(opened) => Some(Ok(opened)),
        None if !moved && client.advertised(messages::OPEN) => match client.open_after_turn(&session, READ, computer, had.as_deref(), &words) {
            Ok(opened) if !opened.is_at(location, place) => {
                shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).moved = true;
                None
            }
            Err(error) if computer.is_some() && error.not_now() => None,
            opened => Some(opened.map(Opening::Together)),
        },
        None => None,
    };
    let mut told = None;
    let mut working = None;
    let page = match opened {
        Some(Ok(Opening::Separate(page, run))) => {
            told = Some((Some(run), Vec::new()));
            Ok(page)
        }
        Some(Ok(Opening::Together(mut opened))) => {
            told = Some((opened.run(), opened.take_parts()));
            shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).page = opened.read.take().map(Arc::new);
            working = Some(opened.working_title);
            Ok(opened.page)
        }
        Some(Err(error)) => Err(error),
        None => client.conversation_page(&session, location, place, READ),
    };
    let page = match page {
        Ok(page) if page.away.is_some() => {
            let mut now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            now.during = None;
            if known.is_some() {
                now.reconnecting = known;
            }
            // (What its computer last said stays as it is: only that it's away now is added.)
            now.conversation.cached = true;
            now.conversation.wake = page.wake.clone();
            now.conversation.project = page.project.clone();
            now.conversation.landing = page.landing.clone();
            if now.live {
                now.conversation.away = page.away;
            } else {
                let away = page.away.clone();
                now.conversation.catch_up(page.data, None, &[], Some(false));
                now.conversation.away = away;
            }
            latest.put(ConversationUpdate::Conversation(now.conversation.clone()));
            return Read::Away;
        }
        page => page,
    };
    let (project, landing) = page.as_ref().ok().map(|page| (page.project.clone(), page.landing.clone())).unwrap_or_default();
    let read = page.map(|page| {
        let earlier = page.earlier(READ);
        (page.data, earlier)
    });
    let (parts, running) = match (&read, told) {
        // Read only the parts the open did not supply.
        (Ok((messages, _)), Some((running, parts))) => {
            shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).parts.take(parts);
            let owner = client.conversation_owner(location);
            (owner.as_ref().map_or_else(Vec::new, |owner| read_parts(owner, shown, messages)), running)
        }
        // Its parts and whether it runs, read together: on another computer each is a trip there.
        (Ok((messages, _)), None) => thread::scope(|scope| {
            let parts = scope.spawn(|| {
                let owner = client.conversation_owner(location);
                owner.as_ref().map_or_else(Vec::new, |owner| read_parts(owner, shown, messages))
            });
            let running = runtime_run(client, location, place, &session);
            (parts.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), running)
        }),
        (Err(_), _) => (Vec::new(), None),
    };
    let missing = read.as_ref().is_err_and(|error| error.status() == Some(404));
    let absent = missing.then(|| confirmed_missing(client, &session, computer)).flatten();
    let mut now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let during = now.during.take().unwrap_or_default();
    match read {
        Ok((messages, earlier)) => {
            now.parts.take(parts);
            let gap = known.filter(|anchor| earlier.is_some() && !messages.iter().any(|row| anchor.ids.contains(row.id())))
                .map(|anchor| (anchor, std::mem::take(&mut now.conversation.messages), now.conversation.earlier.take()));
            now.conversation.catch_up(messages, earlier, &during, running);
            // A live event during the join is still on a partial page.
            now.conversation.cached = gap.is_some();
            if working.is_some() {
                now.conversation.working_title = working;
            }
            now.conversation.away = None;
            now.conversation.wake = None;
            now.conversation.project = project;
            now.conversation.landing = landing;
            now.live = true;
            let Shown { conversation, parts, .. } = &mut *now;
            conversation.take_parts(parts);
            let mut failed = None;
            if let Some((anchor, before, earlier)) = gap {
                drop(now);
                failed = read_gap(client, location, shown, anchor, before, earlier).err();
                now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                now.conversation.cached = false;
            }
            now.conversation.page_read = Some(started);
            client.shown.keep(&now.conversation);
            latest.put(ConversationUpdate::Conversation(now.conversation.clone()));
            if let Some(error) = failed {
                latest.put(ConversationUpdate::EarlierFailed(error));
            }
            Read::Shown
        }
        Err(error) => {
            if let Some(refusal) = absent.filter(|_| during.is_empty()) {
                client.shown.forget(&session);
                latest.put(ConversationUpdate::Gone(refusal));
                return Read::Gone;
            }
            if known.is_some() {
                now.reconnecting = known;
            }
            now.conversation.cached = true;
            if missing && now.live {
                latest.put(ConversationUpdate::Conversation(now.conversation.clone()));
            }
            Read::Failed(error)
        }
    }
}

/// What it holds made more, by a stretch that meets it, or less.
fn held(shown: &Mutex<Shown>, latest: &ConversationUpdates, wants: &Wants) {
    let (join, keep, mut changed) = {
        let mut wanted = wants.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (wanted.join.take(), wanted.keep.take(), std::mem::take(&mut wanted.say))
    };
    let mut now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(stretch) = join.filter(|stretch| stretch.meets(&now.conversation)) {
        let Conversation { mut messages, earlier, .. } = *stretch;
        // (One that starts among them has nothing more to say.)
        if messages.first().is_some_and(|first| !now.conversation.has(first.id())) {
            messages.reverse();
            now.conversation.earlier = None;
            now.conversation.take_earlier(messages, earlier);
        }
        changed = true;
    }
    if let Some((first, last)) = keep.zip(now.conversation.messages.last().map(|last| last.id().to_owned())) {
        changed |= now.conversation.keep_near(&first, &last);
    }
    if changed {
        latest.put(ConversationUpdate::Conversation(now.conversation.clone()));
    }
}

/// Reads the messages before those shown, and puts them ahead.
fn read_earlier(client: &BoxClient, location: &messages::Location, shown: &Mutex<Shown>, latest: &ConversationUpdates) {
    let (session, place, cursor) = {
        let now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(cursor) = now.conversation.earlier.clone() else { return };
        (now.conversation.session.clone(), now.conversation.place, cursor)
    };
    match earlier_page(client, location, place, &session, &cursor) {
        Ok((older, earlier)) => {
            add_earlier(client, location, shown, older, earlier);
            let now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            client.shown.keep(&now.conversation);
            latest.put(ConversationUpdate::Conversation(now.conversation.clone()));
        }
        Err(error) => latest.put(ConversationUpdate::EarlierFailed(error)),
    }
}

fn add_earlier(client: &BoxClient, location: &messages::Location, shown: &Mutex<Shown>, older: Vec<Message>, earlier: Option<String>) {
    let parts = client.conversation_owner(location).map_or_else(Vec::new, |owner| read_parts(&owner, shown, &older));
    let mut now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    now.parts.take(parts);
    now.conversation.take_earlier(older, earlier);
    let Shown { conversation, parts, .. } = &mut *now;
    conversation.take_parts(parts);
}

/// The parts of those of `messages` from before, as their box reads them; none where it couldn't
/// say (they show as written, and are asked again with the next read).
fn read_parts(client: &BoxClient, shown: &Mutex<Shown>, messages: &[Message]) -> Vec<((String, String), Parts)> {
    let unread = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).parts.unread(messages);
    if unread.is_empty() {
        return Vec::new();
    }
    match client.read_parts(&unread) {
        Ok(parts) => unread.into_iter().zip(parts).collect(),
        Err(_) => Vec::new(),
    }
}

/// Whether a run is under way in it, and which, as its engine (or bridge) says
/// (`api/session/active`); none when it couldn't say.
fn runtime_run(client: &BoxClient, location: &messages::Location, place: Where, session: &str) -> Option<messages::Run> {
    if matches!(location, messages::Location::Peer { .. }) {
        return client.conversation_runtime(session, location).ok().map(|runtime| runtime.run);
    }
    let active: Value = client.get(&format!("{}api/session/active", place.prefix())).ok()?;
    let busy = active.get("data")?.as_object()?.get(session);
    Some(messages::Run {
        running: busy.is_some(),
        turn: busy.and_then(|busy| busy["turn"].as_str()).map(str::to_owned),
        activity: busy.and_then(|busy| serde_json::from_value(busy["activity"].clone()).ok()),
    })
}

/// Reads as it's asked to (and on its timer while one's set), until it's ended or the conversation's
/// gone. A read that fails is tried again, and said only once it's failed a while.
fn reader(client: &BoxClient, location: &messages::Location, shown: &Mutex<Shown>, latest: &ConversationUpdates, stop: &Stop, wants: &Wants, timing: Timing) {
    let mut backoff = Backoff::new(timing);
    let mut patience = Patience::new(timing);
    while let Some((again, earlier, check_turn)) = wants.next() {
        if stop.is_stopped() {
            return;
        }
        held(shown, latest, wants);
        if earlier {
            read_earlier(client, location, shown, latest);
        }
        if !again {
            if !check_turn {
                continue;
            }
            // A turn can end between opening the page and subscribing, or its end can
            // go unheard (with another begun since, which Stop must name). Ask only for the
            // runtime until it says to catch up the page.
            let (session, place, turn) = {
                let now = shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if !now.conversation.running {
                    continue;
                }
                (now.conversation.session.clone(), now.conversation.place, now.conversation.turn.clone())
            };
            let run = runtime_run(client, location, place, &session);
            if run.is_none_or(|run| run.running && run.turn == turn) {
                continue;
            }
        }
        match read_with(client, location, shown, latest, None, wants.begin_read()) {
            Read::Shown => {
                backoff.reset();
                patience.came();
                if shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).unheard {
                    wants.again_in(timing.conversation_again);
                }
            }
            // (Read again in a while, or as soon as its events say it's back, to catch up then. At
            // most as long apart as a conversation read on a timer: its box answers its last copy
            // from here at once, and may still say it's away just after its events come back, so
            // it follows its computer's return as the list of computers does.)
            Read::Away => wants.again_in(backoff.delay().min(timing.conversation_again)),
            Read::Gone => {
                stop.stop();
                return;
            }
            Read::Failed(error) => {
                wants.failed();
                // An unconfirmed 404 can be the local list catching up to a new session.
                let checking = error.status() == Some(404);
                let error = if checking { checking_location() } else { error };
                if (!checking && matches!(location, messages::Location::Peer { .. })) || patience.says(&error) {
                    latest.put(ConversationUpdate::Failed(error));
                }
                if backoff.wait(stop) {
                    return;
                }
                wants.again();
            }
        }
    }
}

// A missing page alone cannot end a follow. Confirm with the setup, including the
// computer the box named, in case the local list still predates the start.
fn confirmed_missing(client: &BoxClient, session: &str, computer: Option<&str>) -> Option<Refusal> {
    match client.where_is_on(session, computer) {
        Err(Error::Refused(refusal)) if refusal.status == 404 => Some(refusal),
        _ => None,
    }
}

fn checking_location() -> Error {
    Error::Unreachable("Still checking where this conversation is.".into())
}

fn follow_conversation(client: BoxClient, session: String, computer: Option<&str>, timing: Timing, latest: &ConversationUpdates, stop: &Stop, wants: &Arc<Wants>) {
    let mut backoff = Backoff::new(timing);
    let mut patience = Patience::new(timing);
    // Shown here lately: that at once, as its box is read again.
    let kept = client.shown.get(&session);
    if let Some(kept) = &kept {
        latest.put(ConversationUpdate::Conversation(kept.clone()));
    }
    // Where it lives, once: where its box opens it in one answer, with its newest page, whether
    // it runs and its parts, shown at once (another computer's in one trip there, not three in a
    // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    // row). A box from before says where it is first, then its page.
    let opens = client.has_feature(messages::OPEN).unwrap_or(false);
    // The next read of a saved page leaves out the parts of unchanged messages too.
    let mut had: Option<(kuvo_wire::page::Page, ReadParts)> = None;
    let (location, place, opened, started) = loop {
        if !wants.visible() { return; }
        let started = wants.begin_read();
        let found = if opens {
            match client.open_conversation_on(&session, READ, computer, had.as_ref().map(|(page, _)| page)) {
                Ok(mut opened) => match opened.found() {
                    Some((location, place)) => Ok((location, place, Some(Opening::Together(opened)))),
                    // Its computer not answering: the last copy its nearest box kept, meanwhile.
                    None if opened.page.away.is_some() => {
                        let mut parts = had.take().map(|(_, parts)| parts).unwrap_or_default();
                        parts.take(opened.take_parts());
                        parts.retain_for(&opened.page.data);
                        parts.apply(&mut opened.page.data);
                        had = opened.read.map(|page| (page, parts));
                        latest.put(ConversationUpdate::Conversation(away_copy(&session, opened.page)));
                        if backoff.wait(stop) {
                            return;
                        }
                        continue;
                    }
                    None => Err(Error::Unreadable),
                },
                Err(error) if error.status() == Some(404) => {
                    if let Some(refusal) = confirmed_missing(&client, &session, computer) {
                        client.shown.forget(&session);
                        latest.put(ConversationUpdate::Gone(refusal));
                        return;
                    }
                    Err(checking_location())
                }
                Err(error) => Err(error),
            }
        } else {
            // Only the setup's lookup can say a conversation is gone.
            match client.where_is_on(&session, computer) {
                Ok(location) => client.conversation_runtime(&session, &location).map(|runtime| (location, runtime.place, None)).map_err(|error| {
                    if error.status() == Some(404) { checking_location() } else { error }
                }),
                Err(Error::Refused(refusal)) if refusal.status == 404 => {
                    client.shown.forget(&session);
                    latest.put(ConversationUpdate::Gone(refusal));
                    return;
                }
                Err(error) => Err(error),
            }
        };
        match found {
            Ok((location, place, opened)) => break (location, place, opened, started),
            Err(error) => {
                wants.failed();
                if kept.is_some() || patience.says(&error) {
                    latest.put(ConversationUpdate::Failed(error.clone()));
                }
                if error.not_now() && let Some((location, page)) = peer_page(&client, &session, computer) {
                    if page.away.is_some() {
                        latest.put(ConversationUpdate::Conversation(away_copy(&session, page)));
                    } else if let Ok(runtime) = client.conversation_runtime(&session, &location) {
                        break (location, runtime.place, Some(Opening::Separate(page, runtime.run)), started);
                    }
                }
                if backoff.wait(stop) {
                    return;
                }
            }
        }
    };
    // (Going on from what was shown, where it was: its rows keep their revisions, the pages read
    // back stay while the newest reaches them, and what streams meanwhile goes on top of it.)
    let mut conversation = kept.filter(|kept| kept.place == place).unwrap_or_else(|| Conversation::new(&session, place));
    conversation.cached = true;
    let mut parts = had.map(|(_, parts)| parts).unwrap_or_default();
    match &opened {
        Some(Opening::Together(opened)) => parts.retain_for(&opened.page.data),
        Some(Opening::Separate(page, _)) => parts.retain_for(&page.data),
        None => {}
    }
    let shown = Arc::new(Mutex::new(Shown {
        conversation, during: None, reconnecting: None, parts, live: false, unheard: false, moved: false, page: None,
        streamed: Default::default(), finished: None,
    }));
    let newest = shown.clone();
    *wants.reader.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(messages::Reader {
        client: client.clone(),
        location: location.clone(),
        place,
        session: session.clone(),
        newest: Arc::new(move || newest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).conversation.clone()),
    });
    // Opened with its page: shown now. (Read again at once, below, once its events are watched:
    // what came between its page and then, and whether it still runs, are in that read.)
    if let Some(opened) = opened {
        read_with(&client, &location, &shown, latest, Some(opened), started);
    }

    let streaming = client.streams();
    if !streaming {
        wants.read_every(timing.conversation_again);
    }
    while wants.visible() {
        if streaming {
            stop.keep(watch_conversation(&client, &location, &session, place, &shown, latest, wants));
        }
        wants.change(|wanted| {
            wanted.following = true;
            wanted.again = true;
        });
        reader(&client, &location, &shown, latest, stop, wants, timing);
        // A hidden reader parks here with no topics or timer reads. Catch up on
        // return exactly as after a gap, including history loaded by scrolling.
        stop.watches.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
        shown.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).disconnected();
    }
}

fn watch_conversation(client: &BoxClient, location: &messages::Location, session: &str, place: Where,
    shown: &Arc<Mutex<Shown>>, latest: &ConversationUpdates, wants: &Arc<Wants>) -> Watch {
    // Its events, on the line: applied as they come, and read again where they say to. Watched
    // before the first read, so what comes during it is applied on top.
    let wants_events = wants.clone();
    let (theirs, told) = (shown.clone(), latest.clone());
    let elsewhere = matches!(location, messages::Location::Peer { .. });
    let events = format!("{}?session={}&changes=append", place.events_route(), crate::paths::query_value(session));
    client.line().watch(client.page_route(location.read_route(session, events, "events?changes=append")), move |said| {
        let again = match said {
            Said::Data(event) => {
                let mut now = theirs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                now.unheard = false;
                if now.conversation.running && event["type"] == "server.heartbeat" {
                    wants_events.change(|wanted| wanted.check_turn = true);
                }
                let connected = event["type"] == "server.connected";
                if event["data"]["sessionID"] == now.conversation.session
                    && let Some(words) = now.streamed.event(&event)
                {
                    now.finished = Some(words);
                }
                let applied = now.conversation.apply(&event);
                if applied != Applied::Nothing
                    && let Some(during) = now.during.as_mut()
                {
                    during.push(event);
                }
                if matches!(applied, Applied::Changed | Applied::ChangedAndReadAgain) {
                    told.put(ConversationUpdate::Conversation(now.conversation.clone()));
                }
                connected || matches!(applied, Applied::ReadAgain | Applied::ChangedAndReadAgain)
            }
            // What came meanwhile may be missing: read again, bridging the gap. (Its events not
            // ready yet: the box tries again by itself, and says the gap once they come. Another
            // computer's not coming, it isn't answering: read again, and its nearest box answers
            // its last copy, saying so, until it's back.)
            Said::Refused(refusal) if refusal.status >= 500 => {
                wants_events.failed();
                let mut now = theirs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                now.unheard |= elsewhere;
                now.conversation.cached |= elsewhere;
                now.conversation.models_changed += 1;
                if now.live {
                    told.put(ConversationUpdate::Conversation(now.conversation.clone()));
                }
                elsewhere
            }
            Said::Gap | Said::Fresh => {
                let mut now = theirs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                now.unheard = false;
                now.conversation.cached = true;
                now.disconnected();
                now.conversation.models_changed += 1;
                if now.live {
                    told.put(ConversationUpdate::Conversation(now.conversation.clone()));
                }
                true
            }
            Said::Refused(refusal) => {
                told.events_refused(refusal);
                false
            }
        };
        if again {
            wants_events.again();
        }
    })
}

impl BoxClient {
    /// The model list changed on either side, or events may have been missed.
    pub fn follow_model_changes(&self) -> Follow<()> {
        let (sender, updates) = async_channel::bounded(1);
        let latest = Latest { sender, taken: updates.clone() };
        let stop = Arc::new(Stop::default());
        let line = self.line();
        for place in [Where::Engine, Where::Agents] {
            let latest = latest.clone();
            stop.keep(line.watch(format!("{}?models=1", place.events_route()), move |said| match said {
                Said::Data(event) if event["type"].as_str().is_some_and(|kind| crate::messages::MODELS_CHANGED.contains(&kind)) => latest.put(()),
                Said::Gap | Said::Fresh | Said::Refused(_) => latest.put(()),
                _ => {}
            }));
        }
        Follow { updates, stop, wants: None }
    }
}

/// What a follow of one of the box's own lists says (a conversation's asks, its queue).
#[derive(Debug, Clone, PartialEq)]
pub enum Followed<T> {
    /// As it is now.
    Now(T),
    /// The box turned it down, or what it said couldn't be read.
    Failed(Error),
}

/// Apply every delta before handing the latest state to the view. A new source starts with
/// a complete first line, including after the computer has restarted or the topic had a gap.
pub(crate) fn follow_changes<D, T>(
    client: &BoxClient, events: String, merge: impl Fn(&mut T, D) + Send + Sync + 'static,
) -> Follow<Followed<T>>
where D: serde::de::DeserializeOwned, T: Clone + Default + Send + 'static {
    let line = client.line();
    let state = Mutex::new(T::default());
    let asked = Request::get(events.clone());
    on_line(move |latest: Latest<Followed<T>>| {
        line.watch(events, move |said| {
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            match said {
                Said::Fresh | Said::Gap => *state = T::default(),
                Said::Refused(why) => latest.put(Followed::Failed(Error::Refused(why))),
                Said::Data(value) => match read_value::<D>(&asked, &value) {
                    Ok(delta) => {
                        merge(&mut state, delta);
                        latest.put(Followed::Now(state.clone()));
                    }
                    Err(why) => latest.put(Followed::Failed(why)),
                },
            }
        })
    })
}

/// Follows `events` (ndjson: the state now, then a line as it changes) on the line.
pub(crate) fn follow_lines<T: serde::de::DeserializeOwned + Send + 'static>(client: &BoxClient, events: String) -> Follow<Followed<T>> {
    follow_lines_filter_map(client, events, Some)
}

/// The same, each line passed through `fill` before it's handed on: a line that leaves out what's
/// as it was gets it there, so one dropped for a later line (only the latest waits to be taken)
/// loses nothing.
pub(crate) fn follow_lines_filled<T: serde::de::DeserializeOwned + Send + 'static>(client: &BoxClient, events: String, mut fill: impl FnMut(T) -> T + Send + 'static) -> Follow<Followed<T>> {
    follow_lines_filter_map(client, events, move |now| Some(fill(now)))
}

/// The same for counts that must never pass as confirmed while the box can't say them: a box
/// still starting (`5xx`) is said too, as `Failed`, so the view marks what it kept as unconfirmed
/// until the next line. (It still tries again by itself.)
pub(crate) fn follow_lines_saying_unready<T: serde::de::DeserializeOwned + Send + 'static>(client: &BoxClient, events: String) -> Follow<Followed<T>> {
    follow_lines_with(client, events, Some, true)
}

/// Filter a line before it can replace the latest update waiting for the view.
pub(crate) fn follow_lines_filter_map<T: serde::de::DeserializeOwned + Send + 'static>(client: &BoxClient, events: String, take: impl FnMut(T) -> Option<T> + Send + 'static) -> Follow<Followed<T>> {
    follow_lines_with(client, events, take, false)
}

pub(crate) fn follow_lines_with<T: serde::de::DeserializeOwned + Send + 'static>(client: &BoxClient, events: String, take: impl FnMut(T) -> Option<T> + Send + 'static, says_unready: bool) -> Follow<Followed<T>> {
    let line = client.line();
    let take = Mutex::new(take);
    let asked = Request::get(events.clone());
    on_line(move |latest: Latest<Followed<T>>| {
        line.watch(events, move |said| match said {
            Said::Data(value) => match read_value::<T>(&asked, &value) {
                Ok(now) => {
                    let taken = (take.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))(now);
                    if let Some(now) = taken {
                        latest.put(Followed::Now(now));
                    }
                }
                Err(error) => latest.put(Followed::Failed(error)),
            },
            // (Not ready yet, a box starting again: it tries again by itself, and what was said
            // last stays. Only what it turns down is said.)
            Said::Refused(refusal) if refusal.status >= 500 && !says_unready => {}
            Said::Refused(refusal) => latest.put(Followed::Failed(Error::Refused(refusal))),
            // (The next line is the state now.)
            Said::Gap | Said::Fresh => {}
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_answering_after_a_streamed_update_keeps_the_streamed_update() {
        let (sender, taken) = async_channel::bounded(2);
        let latest = Latest { sender, taken: taken.clone() };
        let updates = ConversationUpdates {
            latest,
            last_was_conversation: Arc::new(Mutex::new(true)),
        };
        let mut streamed = Conversation::new("ses_race", Where::Agents);
        streamed.running = false;
        updates.put(ConversationUpdate::Conversation(streamed));
        let mut read = Conversation::new("ses_race", Where::Agents);
        read.running = true;
        updates.put(ConversationUpdate::Conversation(read));

        let first = taken.try_recv().expect("the streamed update stays for the waiter");
        let second = taken.try_recv().expect("the later read is handed on after it");
        assert!(matches!(first, ConversationUpdate::Conversation(now) if !now.running));
        assert!(matches!(second, ConversationUpdate::Conversation(now) if now.running));
        assert!(taken.try_recv().is_err());
    }

    #[test]
    fn a_read_supersedes_a_pending_refusal_and_keeps_a_streamed_update() {
        let (sender, taken) = async_channel::bounded(2);
        let latest = Latest { sender, taken: taken.clone() };
        let updates = ConversationUpdates {
            latest,
            last_was_conversation: Arc::new(Mutex::new(true)),
        };
        let streamed = Conversation::new("ses_race", Where::Agents);
        updates.put(ConversationUpdate::Conversation(streamed));
        updates.events_refused(Refusal::from_answer(403, br#"{"message":"Events denied."}"#));
        let mut read = Conversation::new("ses_race", Where::Agents);
        read.running = true;
        updates.put(ConversationUpdate::Conversation(read));
        let first = taken.try_recv().expect("the streamed update stays");
        let second = taken.try_recv().expect("the read is handed on");
        assert!(matches!(first, ConversationUpdate::Conversation(now) if !now.running));
        assert!(matches!(second, ConversationUpdate::Conversation(now) if now.running));
        assert!(taken.try_recv().is_err(), "the old refusal was superseded");
    }

    #[test]
    fn a_recent_chat_shares_unchanged_output_and_attachments_with_its_reader() {
        let recent = ShownLately::default();
        let mut chat = Conversation::new("recent", Where::Agents);
        let rows = serde_json::json!([
            {"type":"assistant","id":"a","time":{"created":2},"content":[
                {"type":"tool","id":"call","name":"shell","state":{"status":"completed","output":"x".repeat(32768)}},
                {"type":"text","text":"First"}]},
            {"type":"user","id":"u","time":{"created":1},"files":[{"mime":"image/png","data":"z".repeat(32768)}]}
        ]);
        chat.catch_up(serde_json::from_value(rows).unwrap(), None, &[], Some(true));
        recent.keep(&chat);
        let cached = recent.get("recent").unwrap();
        let data = |chat: &Conversation| {
            let [Message::User(user), Message::Assistant(step)] = &chat.messages[..] else { panic!("chat") };
            let messages::Content::Tool { state, .. } = &step.content[0] else { panic!("output") };
            (state["output"].as_str().unwrap().as_ptr(), user.files[0]["data"].as_str().unwrap().as_ptr())
        };
        assert_eq!(data(&chat), data(&cached), "the cache copied large message payloads");
        chat.apply(&serde_json::json!({"type":"session.text.delta","data":{
            "sessionID":"recent","assistantMessageID":"a","ordinal":0,"delta":" reply"}}));
        for (page, expected) in [(&cached, "First"), (&chat, "First reply")] {
            let Message::Assistant(step) = &page.messages[1] else { panic!("step") };
            assert!(matches!(&step.content[1], messages::Content::Text(words) if words == expected));
        }
        for n in 0..SHOWN_LATELY {
            recent.keep(&Conversation::new(format!("chat-{n}"), Where::Agents));
        }
        assert!(recent.get("recent").is_none());
        assert!(recent.get("chat-0").is_some());
    }
}
