//! What an agent proposes for the person to approve: a skill, a setting, later other things. The
//! agent's tool returns at once; the proposal is kept (`run/proposals/<id>.json`) until the person
//! answers its card in that conversation, also after a restart, for three days: no work depends on
//! it, so it then ends by itself, with a line there and nobody woken. The answer
//! goes to the conversation as a message, which carries the card as it was answered: that's the
//! record the conversation keeps. One turned down, or left, can be opened again from there for a month.
//!
//! A proposal says nothing of what it's about: its `ProposalKind` words the card as things are now
//! and carries it out. Only the card's own answer does (`Proposals::reply`, from the app or a
//! paired computer): nothing an agent can call reaches `ProposalKind::apply`.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use http::StatusCode;
use kuvo_agents::file_change::file_change;
use kuvo_engine::{Engine, ExternalAsk, ExternalAskKind, ExternalCard, ExternalDecision, ExternalWaiting, LateAnswer, ProposalPress};
use kuvo_server::{DispatchRequest, Refusal};
use kuvo_store::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, watch};

/// The records' version. A newer one is left as it is, for the version that wrote it.
const VERSION: u32 = 1;
/// How long a card waits for its kind to say how things are now.
const VIEW: Duration = Duration::from_secs(10);
/// How often an answer its conversation couldn't take is tried again, and for how long.
const TELL_AGAIN: Duration = Duration::from_secs(2);
const TELL_FOR: i64 = 7 * 24 * 60 * 60 * 1000;
/// How long one turned down can be opened again.
const REOPEN_FOR: i64 = 30 * 24 * 60 * 60 * 1000;
/// How long one waits for the person.
const LIFE: i64 = 3 * 24 * 60 * 60 * 1000;
/// The longest one sleep towards that end: a timer stands still while the computer sleeps.
const LOOK: Duration = Duration::from_secs(60 * 60);
/// The most of a card its record in the conversation carries; a larger one leaves out its texts.
const RECORD_BYTES: usize = 64 * 1024;

const GONE: &str = "That's been answered, or it isn't asked any more.";
const CHANGED: &str = "This has changed since you opened it. Look at it again, then answer.";
const NO_UNDO: &str = "This can't be undone any more.";
const BUSY: &str = "Your answer is being carried out.";
const OLDER_APP: &str = "This version of Kuvo can't show it. Open this conversation in an up-to-date Kuvo to read and answer it.";

pub type Later<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One kind of thing agents propose. Registered once, as Kuvo starts.
pub trait ProposalKind: Send + Sync {
    /// What the card shows, as things are now. Words where that can't be said now: the card says
    /// them, and can only be turned down.
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>>;
    /// The person said yes. A refusal is shown on the card, which stays to try again.
    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>>;
    /// When this action takes its own conversation away, the owner must
    /// reserve it with the answered card before acknowledging the press.
    fn begin_with_answer<'a>(&'a self, _payload: &'a Value, _answer: Value) -> Later<'a, Result<Value, Refusal>> {
        Box::pin(async { Err(Refusal::new(StatusCode::CONFLICT, UNREAD)) })
    }

    /// What was said yes to goes on after its answer (`Done::then`): a step of it, after a restart
    /// too. `Some`: it isn't over, so it's kept with this payload and this comes again soon.
    fn go_on<'a>(&'a self, _payload: &'a Value) -> Later<'a, Option<Value>> {
        Box::pin(async { None })
    }
    /// The person takes back what was done at once (`Proposals::done_at_once`).
    fn undo<'a>(&'a self, _payload: &'a Value) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async { Err(Refusal::new(StatusCode::NOT_FOUND, NO_UNDO)) })
    }
    /// An Undo that would now take other work with it needs the person's
    /// decision about that work. The original line stays until they decide.
    fn confirm_undo<'a>(&'a self, _payload: &'a Value) -> Later<'a, Result<Vec<Draft>, Refusal>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Takes it back as its message goes (`back`), or does it again as that comes back. None: it was
    /// that way already, so nothing was done. Where someone else changed it since, it's refused. What
    /// taking it back answers is given (`left`) to doing it again.
    fn with_message<'a>(&'a self, _payload: &'a Value, _back: bool, _left: Option<&'a Value>) -> Later<'a, Result<Option<Value>, Refusal>> {
        Box::pin(async { Err(Refusal::new(StatusCode::NOT_FOUND, NO_UNDO)) })
    }
    /// A redo that creates a fresh installation can return its verified
    /// revision. Bind that line's future Undo to just this installation.
    fn redone(&self, _payload: &mut Value, _result: &Value) -> bool { false }

    /// Whether `with_message` needs nothing but this computer: no other computer, service or app
    /// that may be long in answering, or away.
    fn here(&self, _payload: &Value) -> bool {
        false
    }
    /// What it changed, in a few words ("Mira’s job"). None: its title says it.
    fn thing(&self, _payload: &Value) -> Option<String> {
        None
    }
    /// Whether open offers should still appear in this conversation.
    fn offers_enabled(&self) -> bool { true }

    /// The person's press on what was only offered (`AtOnce::show`): to see it, or the other one.
    fn offered<'a>(&'a self, _payload: &'a Value, _action: ProposalPress) -> Later<'a, Result<Offered, Refusal>> {
        Box::pin(async { Err(Refusal::new(StatusCode::NOT_FOUND, NO_UNDO)) })
    }
    /// Why what was done at once can't be taken back now, where that's known: something else
    /// changed it since. Of an offer, what its line says once they said no.
    fn past(&self, _payload: &Value) -> Option<String> {
        None
    }
    /// What came of it, where the person did what an open card asks for elsewhere in the app
    /// (`View::goes`): the card then ends with that.
    fn settled<'a>(&'a self, _payload: &'a Value) -> Later<'a, Option<Done>> {
        Box::pin(async { None })
    }
}

/// A proposal's title, and what's said once it's turned down (as in `Draft`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Named {
    pub title: String,
    pub declined: String,
    pub declined_words: String,
}

/// What a card shows of its proposal. (Another of the person's computers can say it: `settings::from_others`.)
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    /// How it's called now, where what it's about has changed since it was proposed.
    pub named: Option<Named>,
    /// What it is or where it goes, in a line under the title ("New skill").
    pub line: Option<String>,
    /// A bot's face (`{color, shape, face}`).
    pub look: Option<Value>,
    /// The button that carries it out ("Add", "Save"). None: it can't be carried out any more, and
    /// `stale` says why.
    pub verb: Option<String>,
    /// Where `verb` leads instead of answering ("service:linear", "sign-in:<computer>:linear", "add-service:https://…"): the person does it there, and
    /// the card ends by itself (`ProposalKind::settled`).
    pub goes: Option<String>,
    /// The button that turns it down, where "Not Now" doesn't say it ("Keep").
    pub reject: Option<String>,
    /// What's shown is how things are: there's nothing to say yes or no to until the person
    /// changes a text by hand.
    pub by_hand: bool,
    /// Whether `changes` holds only what differs, so all of the text is behind a button.
    pub only_changes: bool,
    pub destructive: bool,
    /// What the person should know before they say yes.
    pub warning: Option<String>,
    pub changes: Vec<Change>,
    /// Several things it proposes together. An app from before these shows `changes` instead, which
    /// then say the same to read.
    pub rows: Vec<Row>,
    /// `verb` for one of the rows, for two, and so on, as the person leaves some out.
    pub verbs: Vec<String>,
    /// What it asks, where that says more than its title ("Delete 14 archived sessions?"), and the
    /// line under that.
    pub asks: Option<(String, String)>,
    /// What it asks where the card isn't seen, in a notice ("Add the skill Release notes?").
    pub notice: Option<String>,
    /// What a yes does, where the button doesn't say it all.
    pub note: Option<String>,
    /// What has changed since it was proposed.
    pub stale: Option<String>,
    /// Why there's no yes just now ("Chief is reading your message"), where it may be another in a
    /// moment. Not now is always there.
    pub holds: Option<String>,
    /// Its texts are changed where they're read, with no Edit Text first.
    pub in_place: bool,
    /// Differs whenever what it's about does: an answer to an older one is refused.
    pub base: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    /// The card's own title, as a field.
    Title,
    /// A short value on its own line.
    #[default]
    Line,
    /// Plain text over more lines.
    Text,
    Markdown,
    /// `patch`, the lines that change.
    Diff,
}

/// One thing a proposal sets.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Change {
    pub key: String,
    pub title: String,
    pub style: Style,
    pub was: Option<String>,
    pub now: Option<String>,
    /// A unified diff, with its counted lines.
    pub patch: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    /// Whether the person can change `now` before they say yes.
    pub editable: bool,
    /// It stays as it is: shown only with the whole text.
    pub same: bool,
    /// It's one fact on a line, which `now` says whole, and this is what about ("time"): its icon.
    pub fact: Option<String>,
    /// Shown once Details is pressed.
    pub more: bool,
    /// It's different from what the card said before.
    pub changed: bool,
    /// How many of its lines show until the rest is asked for.
    pub first: Option<usize>,
    /// All of it, line by line, with what came and went marked in its words (`changes::marked`).
    pub marked: Option<Value>,
}

/// One of several things proposed together, or what came of it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub look: Option<Value>,
    /// The start of what it would do.
    pub words: Option<String>,
    pub small: Option<String>,
    /// The person can leave it out: whether it's in. None: it isn't theirs to pick.
    pub picked: Option<bool>,
    /// A yes made it.
    pub made: bool,
    /// Why it can't be, or couldn't.
    pub failed: Option<String>,
    pub open: Option<String>,
    /// All it sets, once it's opened. The person's texts come back as `<id>/<key>`.
    pub changes: Vec<Change>,
}

/// The person's yes.
pub struct Answer {
    pub session: String,
    /// The rows it's for, by their ids. Empty where there are none to pick.
    pub picked: Vec<String>,
    /// What they changed on the card, by change key.
    pub edited: BTreeMap<String, String>,
    /// The `View::base` they saw.
    pub base: String,
    /// Their own request.
    pub request: DispatchRequest,
    pub keep: Keep,
}

impl Answer {
    /// An agent may have proposed the source days ago. Weigh it again
    /// when this computer actually fetches it, even after a restart.
    pub(crate) async fn source_access(&self, home: &std::path::Path) -> Result<crate::tool_access::ToolAccess, Refusal> {
        let unavailable = || Refusal::new(StatusCode::CONFLICT, "Kuvo couldn’t check Settings › Permissions.");
        let engine = self.keep.proposals.0.engine.get().ok_or_else(unavailable)?;
        let header = engine.work_engine().session_here(&self.session).await.map_err(|_| unavailable())?.unwrap_or_default();
        crate::tool_access::ToolAccess::new(home, engine, &header, Some(&self.session), &Default::default()).await
            .map(|access| access.confirmed()).map_err(|_| unavailable())
    }
}

/// Where a kind keeps what it's about to carry out, before it does: cut short, the card is that
/// from then on, and only that is carried out when it's answered again.
#[derive(Clone)]
pub struct Keep {
    proposals: Proposals,
    id: String,
    revision: String,
}

impl Keep {
    /// This payload in place of the proposal's own, on disk before it returns.
    pub fn payload(&self, payload: Value) -> Result<(), Refusal> {
        self.update(|record| record.payload = payload)
    }

    fn update(&self, change: impl FnOnce(&mut Record)) -> Result<(), Refusal> {
        let unsaved = |error: std::io::Error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Your answer couldn't be kept, so nothing was done: {error}"));
        let _writing = self.proposals.0.writing.lock().expect("proposals");
        let mut record = self.proposals.open().into_iter().find(|record| record.id == self.id && record.revision == self.revision)
            .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, GONE))?;
        change(&mut record);
        self.proposals.write(&record).map_err(unsaved)
    }
}

/// What came of it.
#[derive(Default)]
pub struct Done {
    /// The conversation's line, for the session list and an app without the card ("You added the
    /// skill release-notes.").
    pub line: String,
    /// What the answered card says ("Added. Every agent uses it from its next message.").
    pub words: String,
    /// Its title now, where the person changed it.
    pub title: Option<String>,
    /// The face of the bot it's about, for what was taken back.
    pub look: Option<Value>,
    /// What the answered card opens ("skill:release-notes"), where a client knows how.
    pub open: Option<String>,
    /// The line under its title from then on, where that and `words` say it all: what was set is
    /// read where it's opened, not here.
    pub brief: Option<String>,
    /// Where a yes made several things: each, to open.
    pub rows: Vec<Row>,
    /// What the agent reads.
    pub told: String,
    pub then: Then,
}

/// What comes after the answer is in its conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    #[default]
    Nothing,
    /// It goes on: the kind follows it to its end (`ProposalKind::go_on`).
    GoesOn,
    /// Its own journal takes the answer with it. Older proposals may still need go_on to begin.
    Begins,
    /// Nobody is woken by it: its conversation shows it, and the agent reads it with its next
    /// message.
    NextTurn,
}

impl Then {
    fn is_nothing(&self) -> bool {
        *self == Self::Nothing
    }

    fn goes_on(self) -> bool {
        matches!(self, Self::GoesOn | Self::Begins)
    }
}

/// Who proposes: its conversation (the root one, for a subagent), and a bot's name.
#[derive(Clone, Debug, Default)]
pub struct Asker {
    pub session: String,
    pub child: Option<String>,
    pub bot: Option<String>,
    pub name: Option<String>,
}

/// An open proposal, as it was read (`Proposals::open_with`).
#[derive(Clone, Debug)]
pub struct Open {
    revision: String,
    /// What it's about: a draft with the same takes its place.
    pub key: String,
    pub payload: Value,
}

pub struct Draft {
    pub kind: &'static str,
    /// What it's about ("skill:release-notes"). The same conversation's open proposal about the
    /// same thing is replaced.
    pub key: String,
    /// What the card and the session list say.
    pub title: String,
    /// The conversation's line once it's turned down ("The skill release-notes wasn't added.").
    pub declined: String,
    /// What its folded card says then ("Not added").
    pub declined_words: String,
    /// It only shows how things are, so its conversation isn't waiting on the person.
    pub quiet: bool,
    /// Why, in the agent's words.
    pub reason: Option<String>,
    /// The kind's own. Never sent to a client or an agent, and never a secret.
    pub payload: Value,
}

/// What comes of a press on an offer.
pub enum Offered {
    /// Its line stays, about this from now on.
    Stays(Value),
    /// It's asked on a card, and the line has said its part.
    Card(Draft),
}

/// What was done at once, which the person can take back for a month.
pub struct AtOnce {
    pub kind: &'static str,
    /// Whose line it is, and what it says under that ("Mira", "Now uses Sonnet 5.6").
    pub title: String,
    pub words: String,
    /// What it comes to, in a few words of the agent's.
    pub line: Option<String>,
    pub look: Option<Value>,
    /// What its way back is called ("Undo", "Resume").
    pub undo: &'static str,
    /// It's only an offer: the button that shows it on a card (`undo` is then the no).
    pub show: Option<&'static str>,
    pub changes: Vec<Change>,
    pub open: Option<String>,
    /// The kind's own, for `ProposalKind::undo`.
    pub payload: Value,
}

/// What was done at once in a conversation, as it's kept to be taken back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DoneAtOnce {
    pub id: String,
    pub at: u64,
    kind: String,
    /// What it changed.
    pub thing: String,
    payload: Value,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Proposed {
    pub id: String,
    pub replaced: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    version: u32,
    id: String,
    /// New each time it's proposed again.
    revision: String,
    session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child: Option<String>,
    /// An interrupted apply may already have changed the user's data.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    applying: bool,
    at: u64,
    kind: String,
    key: String,
    title: String,
    declined: String,
    declined_words: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quiet: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    payload: Value,
    /// (Of an `und_` file) nothing was done yet: `ProposalKind::offered` answers it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    offer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answered: Option<Answered>,
}

impl Record {
    fn withdrawable(&self, session: &str) -> bool {
        !self.quiet && !self.applying && (self.session == session || self.child.as_deref() == Some(session))
    }

    fn named(&mut self, view: &View) {
        if let Some(Named { title, declined, declined_words }) = view.named.clone() {
            (self.title, self.declined, self.declined_words) = (title, declined, declined_words);
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Answered {
    accepted: bool,
    line: String,
    told: String,
    at: i64,
    /// The card as it was answered, for its conversation to keep.
    card: Value,
    /// Its conversation has it. (One turned down is kept on, to open again.)
    #[serde(default)]
    delivered: bool,
    /// Its line stays, and no agent is told: nobody answered, or none had asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    left: bool,
    #[serde(default, skip_serializing_if = "Then::is_nothing")]
    then: Then,
}

struct Inner {
    folder: PathBuf,
    kinds: Mutex<HashMap<&'static str, Arc<dyn ProposalKind>>>,
    engine: std::sync::OnceLock<Engine>,
    waiting: watch::Sender<Arc<Vec<ExternalWaiting>>>,
    /// Proposals whose yes is being carried out: neither answered again nor replaced meanwhile.
    applying: Mutex<HashSet<String>>,
    /// Held to change the kept records.
    writing: Mutex<()>,
    answered: Arc<Notify>,
    /// An answer whose doing goes on has been told.
    going: Arc<Notify>,
}

#[derive(Clone)]
pub struct Proposals(Arc<Inner>);

impl Proposals {
    pub fn new(home: &std::path::Path) -> Self {
        let proposals = Self(Arc::new(Inner {
            folder: home.join("run/proposals"),
            kinds: Mutex::default(),
            engine: std::sync::OnceLock::new(),
            waiting: watch::channel(Arc::default()).0,
            applying: Mutex::default(),
            writing: Mutex::default(),
            answered: Arc::default(),
            going: Arc::default(),
        }));
        proposals.changed();
        proposals
    }

    pub fn register(&self, kind: &'static str, how: Arc<dyn ProposalKind>) {
        self.0.kinds.lock().expect("proposal kinds").insert(kind, how);
        self.changed();
    }

    /// Answers are told through `engine` from here on, those kept from before a restart too.
    pub fn attach_engine(&self, engine: Engine) {
        if self.0.engine.set(engine.clone()).is_err() {
            return;
        }
        // (The engine holds these for its cards: held weakly here, between rounds.)
        let (kept, answered) = (Arc::downgrade(&self.0), self.0.answered.clone());
        tokio::spawn(async move {
            loop {
                let Some(inner) = kept.upgrade() else { return };
                let proposals = Self(inner);
                proposals.end_left(now_ms()).await;
                let pending = proposals.tell_answers(&engine).await;
                let ends = proposals.next_end();
                drop(proposals);
                tokio::select! {
                    () = answered.notified() => {},
                    () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::WorkOfferEnd, ends.unwrap_or_default()), if ends.is_some() => {},
                    () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::WorkLateAnswer, TELL_AGAIN), if pending => {},
                }
            }
        });
        // (On its own: a step can take a while, and no answer waits for it.)
        let (kept, going) = (Arc::downgrade(&self.0), self.0.going.clone());
        tokio::spawn(async move {
            loop {
                let Some(inner) = kept.upgrade() else { return };
                let since = Self(inner).go_on().await;
                tokio::select! {
                    () = going.notified() => {},
                    () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::WorkLateAnswer, again_after(since.unwrap_or_default())), if since.is_some() => {},
                }
            }
        });
    }

    /// Ends the open cards whose question the person has answered elsewhere in the app.
    pub async fn settle(&self) {
        let mut ended = false;
        for record in self.open() {
            let Some(done) = (match self.kind(&record.kind) {
                Some(kind) => kind.settled(&record.payload).await,
                None => None,
            }) else { continue };
            if !self.0.applying.lock().expect("proposals").insert(record.id.clone()) { continue; }
            let _claim = Claim(self.clone(), record.id.clone());
            let _writing = self.0.writing.lock().expect("proposals");
            let Some(mut record) = self.open().into_iter().find(|now| now.id == record.id && now.revision == record.revision) else { continue };
            if let Some(title) = done.title { record.title = title; }
            let mut shown = json!({ "words": done.words });
            if let Some(open) = done.open { shown["open"] = json!(open); }
            let card = kept_card(&record, &View { line: done.brief, look: done.look, ..View::default() }, shown);
            record.answered = Some(Answered { accepted: true, line: done.line, told: done.told, at: now_ms(), card, delivered: false, left: false, then: done.then });
            match self.write(&record) {
                Ok(()) => ended = true,
                Err(error) => eprintln!("A card that's done with couldn't be ended: {error}"),
            }
        }
        if ended {
            self.changed();
            self.0.answered.notify_one();
        }
    }

    pub fn waiting(&self) -> watch::Receiver<Arc<Vec<ExternalWaiting>>> {
        self.0.waiting.subscribe()
    }

    /// A new proposal can replace one under the same card ID. An agent only
    /// gets to take back the revision it saw. Reading never renders a card
    /// (which could contact another computer for its current settings).
    pub fn open_for(&self, session: &str) -> Vec<(String, String)> {
        self.open().into_iter().filter(|r| r.withdrawable(session) && !self.is_applying(&r.id))
            .map(|r| (format!("{}.{}", r.id, r.revision), r.title)).collect()
    }

    pub fn withdraw(&self, session: &str, token: &str) -> std::io::Result<bool> {
        let Some((id, revision)) = token.split_once('.') else { return Ok(false) };
        {
            // Reply reads the current revision under this same lock *after*
            // claiming it. It either has the claim already or will find it gone.
            let _writing = self.0.writing.lock().expect("proposals");
            let Some(record) = self.open().into_iter().find(|r| {
                r.withdrawable(session) && r.id == id && r.revision == revision
            }) else { return Ok(false) };
            if self.is_applying(id) { return Ok(false); }
            kuvo_store::files::remove_file_synced(&self.0.folder.join(format!("{}.json", record.id)))?;
        }
        self.changed();
        Ok(true)
    }

    /// Something the open cards show has changed: they're read again.
    pub fn changed(&self) {
        let open = self.open().iter().filter(|record| !record.quiet).map(|record| ExternalWaiting {
            posted: true,
            child: record.child.clone(),
            id: record.id.clone(),
            session: record.session.clone(),
            at: record.at,
            kind: ExternalAskKind::Proposal,
        }).collect();
        self.0.waiting.send_replace(Arc::new(open));
    }

    /// Kept for the person to answer. The agent goes on.
    pub async fn propose(&self, asker: Asker, draft: Draft) -> Result<Proposed, String> {
        self.put(asker, draft, None, false)
    }

    /// In place of the open one it was made from, as `open_with` read it: only while that's still
    /// how it is. One the person has answered since, also where carrying it out was cut short, stays.
    pub async fn propose_instead(&self, asker: Asker, draft: Draft, of: &Open) -> Result<Proposed, String> {
        self.put(asker, draft, Some(of), false)
    }

    /// A direct request needs the same durable follow-up as an answered
    /// proposal. It never has an open card or sends an answer to the agent.
    pub fn follow(&self, asker: Asker, draft: Draft) -> Result<Proposed, String> {
        self.put(asker, draft, None, true)
    }

    fn put(&self, asker: Asker, draft: Draft, of: Option<&Open>, direct: bool) -> Result<Proposed, String> {
        let unsaved = |error: std::io::Error| format!("Couldn't keep the proposal: {error}");
        let made = {
            let _writing = self.0.writing.lock().expect("proposals");
            let same = self.open().into_iter().find(|record| {
                record.session == asker.session && record.kind == draft.kind && record.key == draft.key
                    && !self.is_applying(&record.id)
            });
            if let Some(of) = of
                && same.as_ref().is_none_or(|same| same.revision != of.revision || same.payload != of.payload)
            {
                return Err(ANSWERED_SINCE.into());
            }
            let replaced = same.is_some();
            let id = same.map_or_else(|| random("prp_"), |same| same.id);
            self.write(&Record {
                version: VERSION,
                id: id.clone(),
                revision: random(""),
                session: asker.session,
                child: asker.child,
                applying: false,
                at: u64::try_from(now_ms()).unwrap_or_default(),
                kind: draft.kind.into(),
                key: draft.key,
                title: draft.title,
                declined: draft.declined,
                declined_words: draft.declined_words,
                quiet: draft.quiet,
                reason: draft.reason.as_deref().and_then(kuvo_engine::ask_reason),
                bot: asker.bot,
                name: asker.name,
                payload: draft.payload,
                offer: false,
                answered: direct.then(|| Answered {
                    accepted: true, line: String::new(), told: String::new(), at: now_ms(),
                    card: Value::Null, delivered: true, left: false, then: Then::Begins,
                }),
            }).map_err(unsaved)?;
            Proposed { id, replaced }
        };
        if !direct || made.replaced { self.changed(); }
        if direct { self.0.going.notify_one(); } else { self.0.answered.notify_one(); }
        Ok(made)
    }

    /// What a conversation's open proposals of a kind keep.
    pub fn open_with(&self, session: &str, kind: &str) -> Vec<Open> {
        self.open().into_iter().filter(|record| record.session == session && record.kind == kind)
            .map(|record| Open { revision: record.revision, key: record.key, payload: record.payload }).collect()
    }

    /// The conversation where an open card about `key` only shows how things are.
    pub fn quiet_about(&self, kind: &str, key: &str) -> Option<String> {
        self.open().into_iter().find(|record| record.quiet && record.kind == kind && record.key == key).map(|record| record.session)
    }

    /// Keeps what was done at once (`run/proposals/und_<id>.json`), and says it as the agent's step
    /// carries it, with its `undo`.
    pub fn done_at_once(&self, asker: Asker, done: AtOnce) -> Result<Value, String> {
        self.keep_step(asker, done, None, false).map(|(step, _)| step)
    }

    /// Keep Undo before starting work. Retrying a request, including after a
    /// restart, gets the very same plan and Undo. Only the returned plan runs.
    pub fn plan_once(&self, asker: Asker, done: AtOnce, key: &str) -> Result<(Value, Value), String> {
        self.keep_step(asker, done, Some(key), false)
    }

    /// Keep the request before sending it. A repeat in a later turn can
    /// find an unanswered request, even after a restart. It isn't an Undo
    /// or part of a conversation rewind until its owner has answered.
    pub fn plan_with_owner(&self, asker: Asker, done: AtOnce, key: &str) -> Result<(Value, Value), String> {
        self.keep_step(asker, done, Some(key), true)
    }

    pub fn owner_confirmed(&self, id: &Value) -> Result<(), String> {
        let tail = id.as_str().and_then(|id| id.strip_prefix("prp_"))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())).ok_or(NO_UNDO)?;
        let _writing = self.0.writing.lock().expect("proposals");
        let done = self.0.folder.join(format!("und_{tail}.json"));
        if done.is_file() { return Ok(()); }
        kuvo_store::files::replace_synced(&self.0.folder.join(format!("wait_{tail}.json")), &done)
            .map_err(|error| format!("The change was made, but Kuvo couldn’t show Undo yet. Try the same request again. {error}"))
    }

    fn keep_step(&self, asker: Asker, done: AtOnce, key: Option<&str>, waiting: bool) -> Result<(Value, Value), String> {
        let tail = random("");
        let record = Record {
            version: VERSION,
            id: format!("prp_{tail}"),
            revision: random(""),
            session: asker.session,
            child: asker.child,
            applying: false,
            at: u64::try_from(now_ms()).unwrap_or_default(),
            kind: done.kind.into(),
            key: key.unwrap_or_default().into(),
            title: done.title,
            declined: String::new(),
            declined_words: String::new(),
            quiet: true,
            reason: None,
            bot: asker.bot,
            name: asker.name,
            payload: done.payload,
            offer: done.show.is_some(),
            answered: None,
        };
        let view = View { line: done.line, changes: done.changes, look: done.look, ..View::default() };
        let mut shown = json!({ "words": done.words, "undo": done.undo, "at": record.at });
        if let Some(show) = done.show { shown["show"] = json!(show); }
        if let Some(open) = done.open { shown["open"] = json!(open); }
        let _writing = self.0.writing.lock().expect("proposals");
        let old = u64::try_from(now_ms() - REOPEN_FOR).unwrap_or_default();
        for (file, kept) in self.steps(true) {
            if kept.at < old {
                let _ = std::fs::remove_file(file);
            } else if key.is_some() && kept.kind == record.kind && kept.session == record.session
                && (kept.key == record.key || waiting
                    && file.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("wait_"))
                    && record.payload["retry"].is_string() && kept.payload["retry"] == record.payload["retry"])
            {
                shown["at"] = json!(kept.at);
                return Ok((kept_card(&kept, &view, shown), kept.payload));
            }
        }
        let prefix = if waiting { "wait" } else { "und" };
        self.keep(&format!("{prefix}_{tail}.json"), &record).map_err(|error| format!("Couldn't keep how to undo it: {error}"))?;
        Ok((kept_card(&record, &view, shown), record.payload))
    }

    /// If the box stopped between a write and its line, a repeat can put
    /// the original Undo back on the step. The caller checks the actual
    /// saved value before reporting success. Never save a second copy of
    /// the user's words in the proposal.
    pub fn saved_change(&self, session: &str, kind: &str, retry: &Value) -> Option<(Value, Value)> {
        let (_, kept) = self.undos().into_iter().filter(|(_, kept)|
            kept.session == session && kept.kind == kind && !kept.offer
            && !retry.is_null() && kept.payload.get("retry") == Some(retry)
        ).max_by_key(|(_, kept)| kept.at)?;
        let step = kept_card(&kept, &View::default(), json!({ "undo": "Undo", "at": kept.at }));
        Some((step, kept.payload))
    }

    /// A replay of a different invocation can still be the same change.
    pub async fn already_shown(&self, session: &str, id: &Value) -> bool {
        let Some(source) = self.0.engine.get().and_then(Engine::agent_source) else { return false };
        let Ok(rows) = source.recent(session, 64).await else { return false };
        rows.iter().filter_map(|row| row["metadata"]["kuvo"]["toolResults"].as_object())
            .flat_map(|results| results.values())
            .flat_map(|result| result["changed"].as_array().into_iter().flatten())
            .any(|step| &step["id"] == id)
    }

    /// The action the person saw on the step. A repeated dismissal is still a dismissal.
    pub async fn press(&self, session: &str, id: &str, action: ProposalPress) -> Result<(), Refusal> {
        let gone = || Refusal::new(StatusCode::NOT_FOUND, NO_UNDO);
        let tail = id.strip_prefix("prp_").filter(|tail| !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_alphanumeric())).ok_or_else(gone)?;
        if !self.0.applying.lock().expect("proposals").insert(id.to_owned()) {
            return Err(Refusal::new(StatusCode::CONFLICT, BUSY));
        }
        let claim = Claim(self.clone(), id.to_owned());
        let tail = tail.to_owned();
        let file = self.0.folder.join(format!("und_{tail}.json"));
        let mut record = kuvo_store::files::read_json::<Record>(&file).ok().flatten()
            .filter(|record| record.version == VERSION && record.session == session && (record.offer || action == ProposalPress::Undo)).ok_or_else(gone)?;
        let proposals = self.clone();
        // (It goes on if their app goes away meanwhile.)
        tokio::spawn(async move {
            let _claim = claim;
            let kind = proposals.kind(&record.kind).ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, UNREAD))?;
            if record.offer {
                if !kind.offers_enabled() { return Err(Refusal::new(StatusCode::NOT_FOUND, NO_UNDO)); }
                match kind.offered(&record.payload, action).await? {
                    Offered::Stays(payload) => {
                        record.payload = payload;
                        let _writing = proposals.0.writing.lock().expect("proposals");
                        proposals.keep(&format!("und_{tail}.json"), &record).map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, format!("That couldn't be kept: {error}")))?;
                    }
                    Offered::Card(draft) => {
                        let asker = Asker { session: record.session, child: record.child, bot: record.bot, name: record.name };
                        proposals.propose(asker, draft).await.map_err(|why| Refusal::new(StatusCode::CONFLICT, why))?;
                        let _ = std::fs::remove_file(&file);
                    }
                }
                proposals.changed();
                return Ok(());
            }
            let confirm = kind.confirm_undo(&record.payload).await?;
            if !confirm.is_empty() {
                for draft in confirm {
                    let asker = Asker { session: record.session.clone(), child: record.child.clone(), bot: record.bot.clone(), name: record.name.clone() };
                    proposals.propose(asker, draft).await.map_err(|why| Refusal::new(StatusCode::CONFLICT, why))?;
                }
                return Ok(());
            }
            let done = kind.undo(&record.payload).await?;
            if let Some(title) = done.title { record.title = title; }
            let mut shown = json!({ "words": done.words, "undone": true });
            if let Some(open) = done.open { shown["open"] = json!(open); }
            record.answered = Some(Answered {
                accepted: true, line: done.line, told: done.told, at: now_ms(),
                card: kept_card(&record, &View { look: done.look, ..View::default() }, shown), delivered: false, left: false, then: done.then,
            });
            {
                let _writing = proposals.0.writing.lock().expect("proposals");
                proposals.write(&record).map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, format!("It's undone, but that couldn't be kept: {error}")))?;
                let _ = std::fs::remove_file(&file);
            }
            proposals.changed();
            proposals.0.answered.notify_one();
            Ok(())
        }).await.unwrap_or_else(|_| Err(Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "That couldn't be finished. Try again.")))
    }

    /// What was done at once in `session` and can still be taken back, by its id; and, of what
    /// can't any more, what its line says instead. An offer they said no to has both.
    pub fn takes_back(&self, session: &str) -> Vec<Value> {
        self.undos().into_iter().filter(|(_, record)| record.session == session).filter_map(|(_, record)| {
            let kind = self.kind(&record.kind);
            if record.offer && kind.as_ref().is_none_or(|kind| !kind.offers_enabled()) { return None; }
            let past = kind.and_then(|kind| kind.past(&record.payload));
            let undo = (record.offer && past.is_some()).then_some("Undo");
            Some(filled(json!({ "id": record.id, "past": past, "undo": undo })))
        }).collect()
    }

    /// Whether anything of this kind can still be taken back in some conversation.
    pub fn undo_payloads(&self, kind: &str) -> Vec<Value> {
        self.undos().into_iter().filter(|(_, record)| record.kind == kind).map(|(_, record)| record.payload).collect()
    }

    /// What was done at once in `session` and can still be taken back, the newest first.
    pub fn done_in(&self, session: &str) -> Vec<DoneAtOnce> {
        let mut done: Vec<DoneAtOnce> = self.undos().into_iter().filter(|(_, record)| record.session == session && !record.offer).map(|(_, record)| {
            let thing = self.kind(&record.kind).and_then(|kind| kind.thing(&record.payload)).unwrap_or(record.title);
            DoneAtOnce { id: record.id, at: record.at, kind: record.kind, thing, payload: record.payload }
        }).collect();
        done.sort_by(|a, b| (b.at, &b.id).cmp(&(a.at, &a.id)));
        done
    }

    /// `ProposalKind::with_message` for what was done at once. Nothing is said of it: its line goes
    /// and comes with the message.
    pub async fn take_with_message(&self, done: &DoneAtOnce, back: bool, left: Option<&Value>) -> Result<Option<Value>, Refusal> {
        let kind = self.kind(&done.kind).ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, UNREAD))?;
        let result = kind.with_message(&done.payload, back, left).await?;
        if !back && let Some(answer) = result.as_ref().filter(|v| !v.is_null()) {
            let mut next = done.payload.clone();
            if kind.redone(&mut next, answer) {
                let _writing = self.0.writing.lock().expect("proposals");
                if let Some((file, mut record)) = self.undos().into_iter()
                    .find(|(_, record)| record.id == done.id && record.payload == done.payload)
                {
                    record.payload = next;
                    let name = file.file_name().and_then(|name| name.to_str())
                        .ok_or_else(|| Refusal::new(StatusCode::CONFLICT, NO_UNDO))?;
                    self.keep(name, &record).map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
                }
            }
        }
        Ok(result)
    }

    /// `ProposalKind::here`.
    pub fn is_here(&self, done: &DoneAtOnce) -> bool {
        self.kind(&done.kind).is_some_and(|kind| kind.here(&done.payload))
    }

    /// Its message is gone for good, and what was done with it.
    pub fn forget_done(&self, id: &str) {
        let _writing = self.0.writing.lock().expect("proposals");
        if let Some((file, _)) = self.steps(true).into_iter().find(|(_, record)| record.id == id) { let _ = std::fs::remove_file(file); }
    }

    /// The open proposals of `sessions`, as their cards.
    pub async fn cards(&self, sessions: &[String]) -> Vec<ExternalAsk> {
        let mut cards = Vec::new();
        for mut record in self.open().into_iter().filter(|record| sessions.contains(&record.session)) {
            let view = self.view(&record).await;
            if let Ok(view) = &view { record.named(view); }
            match serde_json::from_value(card(&record, view)) {
                Ok(card) => cards.push(ExternalAsk { at: record.at, card: ExternalCard::Proposal(card) }),
                Err(error) => eprintln!("A proposal's card couldn't be made: {error}"),
            }
        }
        cards
    }

    /// The person's answer on the card. A yes is carried out before this returns, so what stops it
    /// is said on the card; it goes on if their app goes away meanwhile.
    pub async fn reply(
        &self,
        session: &str,
        id: &str,
        decision: ExternalDecision,
        given: &Value,
        request: &DispatchRequest,
    ) -> Result<(), Refusal> {
        if !self.0.applying.lock().expect("proposals").insert(id.to_owned()) {
            return Err(Refusal::new(StatusCode::CONFLICT, BUSY));
        }
        let claim = Claim(self.clone(), id.to_owned());
        // (Read once it's claimed: from here on it isn't replaced. One being replaced right now is
        // finished first.)
        let record = {
            let _writing = self.0.writing.lock().expect("proposals");
            self.open().into_iter().find(|record| record.id == id && record.session == session)
        }.ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, GONE))?;
        let (seen, request) = (given.clone(), request.clone());
        let proposals = self.clone();
        tokio::spawn(async move {
            let _claim = claim;
            proposals.carry_out(record, decision, &seen, request).await
        }).await.unwrap_or_else(|_| Err(Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "That couldn't be finished. Try again.")))
    }

    async fn carry_out(&self, mut record: Record, decision: ExternalDecision, given: &Value, request: DispatchRequest) -> Result<(), Refusal> {
        let seen = given["version"].as_str();
        let stale = || {
            self.changed();
            Refusal::new(StatusCode::CONFLICT, CHANGED)
        };
        let at = now_ms();
        let answered = if decision == ExternalDecision::Reject {
            // (An older app sends no version: it dismisses what it shows.)
            if seen.is_some_and(|seen| !seen.starts_with(&format!("{}.", record.revision))) {
                return Err(stale());
            }
            let view = self.view(&record).await.unwrap_or_default();
            record.named(&view);
            Answered {
                accepted: false,
                line: record.declined.clone(),
                told: format!("{} The user said not now. Go on without it, and don't propose it again unless they ask.", record.declined),
                at,
                card: kept_card(&record, &view, json!({ "words": record.declined_words, "again": "Show Again" })),
                delivered: false,
                left: false,
                then: Then::Nothing,
            }
        } else {
            let kind = self.kind(&record.kind).ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, UNREAD))?;
            let mut view = self.view(&record).await.map_err(|why| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, why))?;
            if view.verb.is_none() || seen != Some(token(&record, &view.base).as_str()) {
                return Err(stale());
            }
            if let Some(holds) = &view.holds {
                return Err(Refusal::new(StatusCode::CONFLICT, format!("{holds}. Look at the card again in a moment.")));
            }
            let edited = edited(&view, &given["edited"])?;
            let picked = picked(&view, &given["picked"])?;
            if view.by_hand && edited.is_empty() {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "There's no change to save yet."));
            }
            for change in &mut view.changes {
                if let Some(text) = edited.get(&change.key) {
                    change.now = Some(text.clone());
                    change.same = false;
                    // (It's their text now, not the lines the agent changed.)
                    if change.style == Style::Diff { change.style = Style::Text; }
                    (change.patch, change.additions, change.deletions) = (None, None, None);
                }
            }
            // (Nobody proposed it: the person fixed it themselves, and no agent waits to hear.)
            let left = record.quiet && view.by_hand;
            let base = view.base.clone();
            let keep = Keep { proposals: self.clone(), id: record.id.clone(), revision: record.revision.clone() };
            // The in-memory claim stops a concurrent withdrawal. Save the
            // same fact for a future resident before the first effect.
            let started = !record.applying && !record.quiet;
            if started {
                keep.update(|latest| latest.applying = true)?;
            }
            let done = kind.apply(&record.payload, Answer {
                session: record.session.clone(), picked, edited, base, request, keep: keep.clone(),
            }).await;
            let done = match done {
                Ok(done) => done,
                Err(why) => {
                    // A refusal releases this attempt, preserving edits and
                    // any earlier approval whose result is still unknown.
                    if started { keep.update(|latest| latest.applying = false)?; }
                    self.changed();
                    return Err(why);
                }
            };
            // (As the kind kept it meanwhile (`Keep::payload`): what goes on is followed by that.)
            if let Some(now) = self.open().into_iter().find(|now| now.id == record.id) { record.payload = now.payload; }
            let mut shown = json!({ "words": done.words });
            if let Some(open) = done.open { shown["open"] = json!(open); }
            if let Some(title) = done.title { record.title = title; }
            if done.brief.is_some() || !done.rows.is_empty() {
                view = View { line: done.brief.or(view.line), look: view.look, rows: done.rows, ..View::default() };
            }
            let card = kept_card(&record, &view, shown);
            let delivered = done.then == Then::Begins;
            if delivered {
                record.payload = kind.begin_with_answer(&record.payload, json!({"line":done.line,"card":card}))
                    .await.inspect_err(|_| self.changed())?;
            }
            Answered { accepted: true, line: done.line, told: done.told, at, card, delivered, left, then: done.then }
        };
        let following = answered.delivered && answered.then.goes_on();
        record.applying = false;
        record.answered = Some(answered);
        {
            let _writing = self.0.writing.lock().expect("proposals");
            self.write(&record).map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Your answer couldn't be kept: {error}")))?;
        }
        if following { self.0.going.notify_one(); }
        self.changed();
        self.0.answered.notify_one();
        Ok(())
    }

    /// One turned down, open again: the person changed their mind.
    pub fn reopen(&self, session: &str, id: &str) -> Result<(), Refusal> {
        {
            let _writing = self.0.writing.lock().expect("proposals");
            let kept = self.kept();
            let mut record = kept.iter().find(|record| record.id == id && record.session == session)
                .filter(|record| record.answered.as_ref().is_none_or(|answered| !answered.accepted))
                .cloned()
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "This can't be opened again. Ask for it in the chat."))?;
            // (Open again already, from another computer say.)
            if record.answered.take().is_none() {
                return Ok(());
            }
            if kept.iter().any(|other| other.answered.is_none() && (&other.session, &other.kind, &other.key) == (&record.session, &record.kind, &record.key)) {
                return Err(Refusal::new(StatusCode::CONFLICT, "There's a newer one in this chat."));
            }
            record.revision = random("");
            record.at = u64::try_from(now_ms()).unwrap_or_default();
            self.write(&record).map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Couldn't open it again: {error}")))?;
        }
        self.changed();
        self.0.answered.notify_one();
        Ok(())
    }

    /// Ends those the person left for three days. One that only shows how things are just goes.
    async fn end_left(&self, now: i64) {
        let mut ended = false;
        for record in self.open().into_iter().filter(|record| ends_at(record) <= now) {
            if !self.0.applying.lock().expect("proposals").insert(record.id.clone()) {
                continue;
            }
            let _claim = Claim(self.clone(), record.id.clone());
            let view = self.view(&record).await.unwrap_or_default();
            let _writing = self.0.writing.lock().expect("proposals");
            // (Answered, proposed again or gone meanwhile.)
            let Some(mut record) = self.open().into_iter().find(|now| now.id == record.id && now.revision == record.revision) else { continue };
            ended = true;
            record.named(&view);
            if record.quiet {
                self.remove(&record.id);
                continue;
            }
            let line = format!("{}: {}, no answer in 3 days.", record.title, record.declined_words.to_lowercase());
            let card = kept_card(&record, &view, json!({ "words": format!("{}: no answer in 3 days", record.declined_words), "again": "Show Again" }));
            record.answered = Some(Answered { accepted: false, told: line.clone(), line, at: now, card, delivered: false, left: true, then: Then::Nothing });
            if let Err(error) = self.write(&record) {
                eprintln!("A proposal nobody answered couldn't be ended: {error}");
            }
        }
        if ended {
            self.changed();
        }
    }

    /// How long until the next one ends, or is looked at again.
    fn next_end(&self) -> Option<Duration> {
        let next = self.open().iter().map(ends_at).min()?;
        Some(Duration::from_millis(u64::try_from(next - now_ms()).unwrap_or_default()).clamp(TELL_AGAIN, LOOK))
    }

    /// The open ones the person is told of, as the bell has them.
    pub fn offers(&self) -> Vec<Value> {
        self.open().iter().filter(|record| !record.quiet)
            .map(|record| json!({ "id": record.id, "session": record.session, "at": record.at }))
            .collect()
    }

    /// What an open one asks, said without its card.
    pub async fn asks(&self, id: &str) -> Option<String> {
        let mut record = self.open().into_iter().find(|record| record.id == id)?;
        let view = self.view(&record).await.unwrap_or_default();
        record.named(&view);
        Some(view.notice.or(view.asks.map(|(asks, _)| asks)).unwrap_or(record.title))
    }

    /// A deleted conversation's own proposals go with it. (A bot's stay: its conversation can be
    /// moving, and `forget_bot` ends them.)
    pub fn forget_session(&self, session: &str) {
        self.forget(|record| record.bot.is_none() && record.session == session);
    }

    /// The same for a deleted bot's.
    pub fn forget_bot(&self, bot: &str) {
        self.forget(|record| record.bot.as_deref() == Some(bot));
    }

    fn forget(&self, theirs: impl Fn(&Record) -> bool) {
        {
            let _writing = self.0.writing.lock().expect("proposals");
            for record in self.kept().iter().filter(|record| theirs(record)) {
                self.remove(&record.id);
            }
            for (file, record) in self.steps(true) {
                if theirs(&record) { let _ = std::fs::remove_file(file); }
            }
        }
        self.changed();
    }

    fn remove(&self, id: &str) {
        let _ = std::fs::remove_file(self.0.folder.join(format!("{id}.json")));
    }

    fn kind(&self, name: &str) -> Option<Arc<dyn ProposalKind>> {
        self.0.kinds.lock().expect("proposal kinds").get(name).cloned()
    }

    async fn view(&self, record: &Record) -> Result<View, String> {
        let kind = self.kind(&record.kind).ok_or(UNREAD)?;
        tokio::time::timeout(VIEW, kind.view(&record.payload)).await
            .unwrap_or_else(|_| Err("This computer couldn't check how things are now.".into()))
    }

    fn is_applying(&self, id: &str) -> bool {
        self.0.applying.lock().expect("proposals").contains(id)
    }

    /// Every kept proposal this version can read. One it can't is left as it is.
    fn kept(&self) -> Vec<Record> {
        let mut kept: Vec<Record> = kuvo_store::files::list_of(&self.0.folder).into_iter()
            .filter(|name| name.to_str().is_some_and(|name| name.starts_with("prp_") && name.ends_with(".json")))
            .filter_map(|name| kuvo_store::files::read_json::<Record>(&self.0.folder.join(name)).ok().flatten())
            .filter(|record| record.version == VERSION)
            .collect();
        kept.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
        kept
    }

    /// What can still be taken back, and its file.
    fn undos(&self) -> Vec<(PathBuf, Record)> {
        self.steps(false)
    }

    fn steps(&self, include_waiting: bool) -> Vec<(PathBuf, Record)> {
        kuvo_store::files::list_of(&self.0.folder).into_iter()
            .filter(|name| name.to_str().is_some_and(|name| name.ends_with(".json")
                && (name.starts_with("und_") || include_waiting && name.starts_with("wait_"))))
            .filter_map(|name| {
                let file = self.0.folder.join(name);
                let record = kuvo_store::files::read_json::<Record>(&file).ok().flatten()?;
                (record.version == VERSION).then_some((file, record))
            })
            .collect()
    }

    fn open(&self) -> Vec<Record> {
        self.kept().into_iter().filter(|record| record.answered.is_none()).collect()
    }

    fn write(&self, record: &Record) -> std::io::Result<()> {
        self.keep(&format!("{}.json", record.id), record)
    }

    fn keep(&self, name: &str, record: &Record) -> std::io::Result<()> {
        kuvo_store::files::create_private_dirs(&self.0.folder)?;
        let text = serde_json::to_vec_pretty(record).map_err(std::io::Error::other)?;
        kuvo_store::files::write_secret(&self.0.folder.join(name), &text)
    }

    /// Tells each answer to its conversation, then drops it. Whether some still wait.
    async fn tell_answers(&self, engine: &Engine) -> bool {
        let mut pending = false;
        for mut record in self.kept() {
            let Some(answered) = record.answered.clone() else { continue };
            let age = now_ms() - answered.at;
            let mut told = answered.delivered;
            if !told && let Some(wake) = engine.agents_wake_engine() {
                let answer = LateAnswer {
                    session: &record.session,
                    ask: &record.id,
                    again: &record.revision,
                    asked: json!(record.at),
                    told: &answered.told,
                    line: &answered.line,
                    card: Some(&answered.card),
                };
                told = match answered.then {
                    Then::NextTurn => wake.keep_unanswered(&answer).await.is_ok() && wake.tell_with_next(&answer).await.is_ok(),
                    _ if answered.left || answered.then == Then::Begins => wake.keep_unanswered(&answer).await.is_ok(),
                    _ => wake.tell_answer(answer).await.is_ok(),
                };
            }
            let _writing = self.0.writing.lock().expect("proposals");
            // (Opened again meanwhile: it waits on the person, not on this. Or gone with its
            // conversation.)
            if !self.kept().iter().any(|now| now.id == record.id && now.revision == record.revision) {
                continue;
            }
            let goes_on = told && answered.then.goes_on();
            let keep_for = if !told { TELL_FOR } else if goes_on { i64::MAX } else if answered.accepted { 0 } else { REOPEN_FOR };
            if age >= keep_for {
                self.remove(&record.id);
            } else if told && !answered.delivered {
                record.answered = Some(Answered { delivered: true, ..answered });
                let _ = self.write(&record);
                if goes_on { self.0.going.notify_one(); }
            }
            pending |= !told && age < TELL_FOR;
        }
        pending
    }

    /// A step of each thing that goes on after its answer, dropped once it's over. How long ago the
    /// latest of those left was answered.
    async fn go_on(&self) -> Option<i64> {
        let mut latest = None;
        for mut record in self.kept() {
            let Some(answered) = record.answered.as_ref().filter(|answered| answered.delivered && answered.then.goes_on()) else { continue };
            let age = now_ms() - answered.at;
            // (Its kind isn't there yet as Kuvo starts.)
            let left = match self.kind(&record.kind) {
                Some(kind) => kind.go_on(&record.payload).await,
                None => Some(record.payload.clone()),
            }.filter(|_| age < TELL_FOR);
            let _writing = self.0.writing.lock().expect("proposals");
            // (Gone with its conversation meanwhile.)
            if !self.kept().iter().any(|now| now.id == record.id) { continue; }
            let Some(payload) = left else { self.remove(&record.id); continue };
            latest = Some(latest.map_or(age, |latest: i64| latest.min(age)));
            if payload != record.payload {
                record.payload = payload;
                if let Err(error) = self.write(&record) { eprintln!("What goes on after an answer couldn't be kept: {error}"); }
            }
        }
        latest
    }
}

const ANSWERED_SINCE: &str = "The user answered the one before while this was being made, so it wasn't put in its place. Go by their answer: it comes as a message, or its card says what's left to do.";

const UNREAD: &str = "Kuvo can't show this yet. It appears here once Kuvo has finished starting on this computer.";

/// When what goes on after an answer is looked at again: soon at first, then less and less often.
fn again_after(age: i64) -> Duration {
    Duration::from_millis(u64::try_from(age / 10).unwrap_or_default()).clamp(TELL_AGAIN, Duration::from_secs(60))
}

/// When an open one ends by itself.
fn ends_at(record: &Record) -> i64 {
    let given = std::env::var("KUVO_TEST_OFFER_LIFE_MS").ok().filter(|_| cfg!(debug_assertions)).and_then(|life| life.parse().ok());
    i64::try_from(record.at).unwrap_or(i64::MAX).saturating_add(given.unwrap_or(LIFE))
}

struct Claim(Proposals, String);

impl Drop for Claim {
    fn drop(&mut self) {
        self.0.0.applying.lock().expect("proposals").remove(&self.1);
    }
}

/// What an answer says it saw: this proposal, and what it's about as it was then.
fn token(record: &Record, base: &str) -> String {
    let hash = Sha256::digest(base.as_bytes());
    let short: String = hash.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    format!("{}.{short}", record.revision)
}

/// The texts the person changed on the card.
fn edited(view: &View, given: &Value) -> Result<BTreeMap<String, String>, Refusal> {
    let refuse = |words: &str| Refusal::new(StatusCode::BAD_REQUEST, words);
    let given = match given {
        Value::Null => return Ok(BTreeMap::new()),
        Value::Object(given) => given,
        _ => return Err(refuse("Send the changed texts by their keys.")),
    };
    let mut edited = BTreeMap::new();
    for (key, text) in given {
        let text = text.as_str().ok_or_else(|| refuse("Send the changed texts by their keys."))?;
        let changes = match key.split_once('/').and_then(|(id, key)| Some((view.rows.iter().find(|row| row.id == id)?, key))) {
            Some((row, key)) => row.changes.iter().find(|change| change.key == key),
            None => view.changes.iter().find(|change| change.key == *key),
        };
        let change = changes.filter(|change| change.editable).ok_or_else(|| refuse("That can't be changed on the card."))?;
        if change.now.as_deref() != Some(text) {
            edited.insert(key.clone(), text.to_owned());
        }
    }
    Ok(edited)
}

/// A client that omits picks only confirms the rows selected by default.
fn picked(view: &View, given: &Value) -> Result<Vec<String>, Refusal> {
    let refuse = |words: &str| Err(Refusal::new(StatusCode::BAD_REQUEST, words));
    let theirs: Vec<&str> = view.rows.iter().filter(|row| row.picked.is_some()).map(|row| row.id.as_str()).collect();
    let picked = match given {
        Value::Null => view.rows.iter().filter(|row| row.picked == Some(true)).map(|row| row.id.clone()).collect(),
        Value::Array(ids) if ids.iter().all(|id| id.as_str().is_some_and(|id| theirs.contains(&id))) => {
            theirs.iter().filter(|id| ids.iter().any(|given| given == **id)).map(|id| (*id).to_owned()).collect::<Vec<_>>()
        }
        _ => return refuse("That can't be picked on the card."),
    };
    if picked.is_empty() && !theirs.is_empty() { return refuse("Pick at least one."); }
    Ok(picked)
}

/// `field`, as the lines that differ from `was`; as it is, for under Edit Text, where none do.
pub fn changed(mut field: Change, was: Option<&str>) -> Change {
    let now = field.now.as_deref();
    if was.map(str::trim_end) == now.map(str::trim_end) {
        field.same = true;
        return field;
    }
    let diff = file_change("text", was, now);
    field.style = Style::Diff;
    field.patch = diff["patch"].as_str().map(str::to_owned);
    field.additions = diff["additions"].as_u64();
    field.deletions = diff["deletions"].as_u64();
    field.was = was.map(str::to_owned);
    field
}

fn shown(changes: &[Change]) -> Vec<Value> {
    changes.iter().map(|change| filled(json!({
        "key": change.key, "title": change.title, "editable": change.editable,
        "style": match change.style {
            Style::Title => "title", Style::Line => "line", Style::Text => "text",
            Style::Markdown => "markdown", Style::Diff => "diff",
        },
        "was": change.was, "now": change.now, "patch": change.patch,
        "additions": change.additions, "deletions": change.deletions, "same": change.same.then_some(true),
        "fact": change.fact, "more": change.more.then_some(true), "changed": change.changed.then_some(true),
        "first": change.first, "marked": change.marked,
    }))).collect()
}

fn rows(rows: &[Row]) -> Option<Vec<Value>> {
    (!rows.is_empty()).then(|| rows.iter().map(|row| filled(json!({
        "id": row.id, "title": row.title, "look": row.look, "words": row.words, "small": row.small, "picked": row.picked,
        "made": row.made.then_some(true), "failed": row.failed, "open": row.open,
        "changes": (!row.changes.is_empty()).then(|| shown(&row.changes)),
    }))).collect())
}

/// The answered card, as its conversation keeps it (`kuvo.proposal` on the answer's message), with
/// what came of it.
fn kept_card(record: &Record, view: &View, came: Value) -> Value {
    let mut card = filled(json!({
        "id": record.id, "kind": record.kind, "title": view.asks.as_ref().map_or(&record.title, |(asks, _)| asks),
        "line": view.asks.as_ref().map(|(_, line)| line).or(view.line.as_ref()),
        "look": view.look,
        "changes": shown(&view.changes).into_iter().filter(|change| change["same"] != true).collect::<Vec<_>>(),
        "rows": rows(&view.rows.iter().map(|row| Row { changes: Vec::new(), ..row.clone() }).collect::<Vec<_>>()),
    }));
    if let (Some(card), Value::Object(came)) = (card.as_object_mut(), came) {
        card.extend(came);
    }
    if card.to_string().len() > RECORD_BYTES {
        card["changes"] = json!([]);
    }
    card
}

/// A refusal of one of the card's texts: the card says it, and puts the person there.
pub fn refused_text(key: &str, words: impl Into<String>) -> Refusal {
    Refusal::json(StatusCode::CONFLICT, json!({ "message": words.into(), "field": key }))
}

fn card(record: &Record, view: Result<View, String>) -> Value {
    let (view, unread) = match view {
        Ok(view) => (view, None),
        Err(why) => (View::default(), Some(why)),
    };
    let message = match &view.line {
        Some(line) => format!("{line}\n\n{OLDER_APP}"),
        None => OLDER_APP.to_owned(),
    };
    filled(json!({
        "id": record.id, "session": record.session, "kind": "other", "posted": true,
        "title": record.title, "message": message, "dismiss": true,
        "shown": filled(json!({
            "title": view.asks.as_ref().map_or(&record.title, |(asks, _)| asks),
            "line": view.asks.as_ref().map(|(_, line)| line).or(view.line.as_ref()), "why": record.reason, "waits": false, "note": view.note,
            "about": if view.destructive { "delete" } else { record.kind.as_str() },
        })),
        "proposal": filled(json!({
            "kind": record.kind,
            "version": token(record, &view.base),
            "line": view.line, "look": view.look, "reason": record.reason,
            "accept": view.verb, "goes": view.goes, "reject": (!view.by_hand).then(|| view.reject.clone().unwrap_or_else(|| "Not Now".into())),
            "byHand": view.by_hand.then_some("Changed by you"),
            "edit": (!view.by_hand && !view.in_place && view.verb.is_some() && view.changes.iter().any(|change| change.editable)).then_some("Edit Text"),
            "destructive": view.destructive, "warning": view.warning,
            "note": unread.or(view.stale), "holds": view.holds,
            "changes": shown(&view.changes), "rows": rows(&view.rows),
            "accepts": (!view.verbs.is_empty()).then_some(view.verbs),
        })),
    }))
}

/// Without the fields there's nothing to say for.
fn filled(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|_, field| !field.is_null());
    }
    value
}

fn random(prefix: &str) -> String {
    let mut bytes = [0u8; 12];
    let _ = getrandom::fill(&mut bytes);
    let letters = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let id: String = bytes.iter().map(|byte| letters[usize::from(*byte) % 62] as char).collect();
    format!("{prefix}{id}")
}

#[cfg(test)]
mod tests;
