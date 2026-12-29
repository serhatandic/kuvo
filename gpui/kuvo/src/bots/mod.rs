//! The Bots area's main view: a bot's page (who it is, what it's doing now, its recent sessions,
//! and its settings in Settings' row style), New Bot, and deleting one, asked first. Everything on
//! it is the box's: the list and what each bot is doing (`kuvo/bots`), its sessions (`kuvo/work`),
//! what New Bot offers (`kuvo/bots/templates`), the models offered. Every change goes to the
//! box's route (`POST kuvo/bots`, `PATCH` and `DELETE kuvo/bots/<id>`) and what it answers is what's
//! drawn after: the bot as it is now, an edit it holds for another computer, or why not, in its
//! words. The app decides nothing but what it draws.
//!
//! Drawn as Settings' pages are: the page's items worked out once each time what they're drawn from
//! changes, then a virtual list that lays out only what's on screen.

mod new;
pub use new::{BotMade, NewBotPage};
mod page;
mod overview;
mod memory;
mod job;
mod work;

use std::collections::{HashMap, HashSet};

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, ListAlignment, ListState, Subscription, Task, px};
use kuvo_box::{BoxClient, bot_words};
use kuvo_box::areas::{Bot, Look};
use kuvo_box::areas::DeleteLine;
use kuvo_box::bots::{BotChange, BotsSaid, Elsewhere, Held, JobChanged, JobSaved, Outcome, Personality, Refused, Templates, WorkState};
use kuvo_box::models::Offered;
use kuvo_box::typed::ModelRef;
use kuvo_ui::{TextField, TextFieldEvent};

use crate::bot_face::LookPart;
use crate::areas::{Reading, reading};
use crate::dots::Dot;
use crate::time;
use crate::unsent::{SentEdit, Written};

/// What the main view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Nothing picked.
    Nothing,
    /// One of the box's bots, by its id.
    Bot(String),
    /// A bot that lives on another of your computers, as the box says that computer last told it
    /// (or, for one none lists, by what's held for it or was refused).
    Elsewhere(String),
    /// New Bot.
    New,
}

/// What the view asks of the window around it.
#[derive(Clone, Debug, PartialEq)]
pub enum BotsEvent {
    /// The Work Queue, with only what this bot (its id and name) is to do.
    Items { bot: String, name: String },
    /// Open a bot's own conversation, with `draft` in its composer where the box gave one.
    Chat { bot: String, session: String, draft: Option<String> },
    /// Open a file on its computer, beside its own conversation.
    File { bot: String, session: String, path: String },
    /// A bot was made in New Bot: it's told `made.first`, in its chat if New Bot still shows (`open`).
    Made { made: Box<BotMade>, open: bool },
    /// The plans of the computer a new one is made on.
    Plans(crate::plan_list::PlansAsked),
    /// Open one of its sessions.
    Session(String),
    /// Pick this row in the sidebar (none: nothing).
    Select(Option<String>),
    /// The bot whose page shows, by its row's key, was deleted here: the sidebar picks another.
    Deleted(String),
    /// The box's bots changed: its list is to be read again.
    Changed,
}

/// What a control asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Chat,
    /// Read again what couldn't be read: the bots, and what the page shows.
    TryAgain,
    OpenSession(String),
    Rename,
    EditLook,
    EditPersonality,
    SetPersonality(Option<String>),
    SetModel(ModelRef),
    /// The effort its model runs at; none: the model's own.
    SetEffort(Option<String>),
    Delete,
    New,
}

/// A sheet over the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Sheet {
    Personality(Personality),
    /// The look being picked.
    Look { look: Look },
    Delete,
}

/// A row's control, at its right.
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Text(String),
    Delete,
    Busy(String),
    MoveTo { bot: String, computer: String, source: Option<crate::moves::RemoteSource> },
    /// What's chosen, and the choices: each one's name, a line under it, what it does, whether it's on.
    Menu { shown: String, choices: Vec<(String, String, Act, bool)>, personality: bool },
    /// A model, from the model picker: what's shown, and the model now.
    Model { shown: String, current: Option<ModelRef> },
}

/// A settings row: its name, a line under it, and its control.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub title: String,
    pub detail: String,
    pub control: Control,
}

/// How a notice reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Waiting,
    Refused,
}

/// Who a page is about, over its tabs.
#[derive(Clone, Debug, PartialEq)]
struct Headed {
    id: String,
    name: String,
    look: Option<Look>,
    /// What it does, in a few words.
    job: String,
    /// Its computer, and why that can't be asked now.
    lives: String,
}

gpui::actions!(bots, [FindNote]);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([gpui::KeyBinding::new("cmd-f", FindNote, Some("BotNotes"))]);
}

/// One of the page list's items.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Profile,
    Heading(String, String, Option<String>),
    Job(job::JobBody),
    NotesHeading { always: bool, count: usize },
    /// `found`: what its row says instead, and where what's looked for is in that.
    MemoryNote { note: Box<kuvo_box::bot_memory::Note>, open: bool, editing: bool, draft: bool, found: Option<(String, std::ops::Range<usize>)> },
    /// What's under an open note's title.
    NoteBody { file: String, body: memory::NoteBody },
    NoNotes,
    /// None has what's looked for; `words`: what was looked through.
    NothingFound { looked_for: String, words: String },
    /// A tab that isn't here: on its way, not to be had (why, and Try Again), or on a computer that
    /// can't be asked now.
    Loading(overview::Tab),
    NotRead { tab: overview::Tab, words: String, retrying: bool },
    OutOfReach(overview::Tab),
    WorkRow(kuvo_box::bots::PageRow),
    /// Its other sessions, not listed yet: how many of them are, and what's said of the rest.
    MoreSessions { shown: usize, rest: work::Rest },
    /// It has nothing to do yet.
    NoWork { name: String },
    Head(Box<Headed>),
    Tabs,
    /// A bot that lives elsewhere: what's known of it here.
    ElsewhereHead { key: String, name: String, look: Option<Look>, line: String },
    Notice { key: String, tone: Tone, title: String, words: String },
    Row(Box<Row>),
    Note { key: String, words: String, busy: bool },
    /// What couldn't be read, and what to do: [`kuvo_ui::CouldntLoad`], in a page's line.
    Failed { key: String, words: String },
    Empty { none: bool },
    End,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileField {
    Name,
    Job,
    Instructions,
}

impl ProfileField {
    const ALL: [Self; 3] = [Self::Name, Self::Job, Self::Instructions];
    /// Those saved as they're left. (The job has its own Save.)
    const INLINE: [Self; 2] = [Self::Name, Self::Job];

    // Like an inline message edit, a bot field can intentionally be cleared.
    // Each field has its own slot so one save can't retire another draft.
    fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Job => "jobLine",
            Self::Instructions => "jobDetails",
        }
    }

    fn slot(self, bot: &str) -> SentEdit {
        SentEdit::new(&format!("bot:{bot}:{}", self.key()))
    }

    // Kept separately because the person can keep typing over a held edit.
    fn held_prefix(self, bot: &str) -> String {
        SentEdit::prefix(&format!("bot-held:{bot}:{}@", self.key()))
    }

    fn keep_hold(self, bot: &str, held: Option<&ProfileHold>, cx: &mut App) {
        let prefix = self.held_prefix(bot);
        let slot = held.map(|hold| format!("{prefix}{}", hold.peer));
        crate::unsent::forget_words(&prefix, |key| Some(key) == slot.as_deref(), cx);
        if let (Some(held), Some(slot)) = (held, slot) {
            crate::unsent::keep_draft(slot, Some(Written { words: held.text.clone(), ..Default::default() }), cx);
        }
    }

    /// The job its draft is written from, beside it. (Quoted, so that none is told from not known.)
    fn base_slot(self, bot: &str) -> SentEdit {
        SentEdit::new(&format!("bot-base:{bot}:{}", self.key()))
    }

    /// What's written goes to its slot, or its slot goes.
    fn keep(self, bot: &str, words: Option<&str>, base: Option<&str>, cx: &mut App) {
        let written = |words: String| Written { words, ..Default::default() };
        self.slot(bot).keep(words.map(|words| written(words.to_owned())), cx);
        if self == Self::Instructions {
            self.base_slot(bot).keep(words.and(base).map(|base| written(serde_json::json!(base).to_string())), cx);
        }
    }

    fn restore(self, bot: &str, cx: &App) -> FieldDraft {
        let Some(edit) = self.slot(bot).read(cx) else { return FieldDraft::default() };
        let held = crate::unsent::draft_under(&self.held_prefix(bot), cx)
            .map(|(peer, edit)| ProfileHold { peer, text: edit.words, status: PeerStatus::Unknown });
        let waiting = held.as_ref().is_some_and(|hold| hold.text == edit.words);
        FieldDraft {
            base: self.base_slot(bot).read(cx).and_then(|base| serde_json::from_str(&base.words).ok()),
            text: edit.words, held, generation: 1, clean_generation: u64::from(waiting),
            // (The job says so in its own place.)
            error: (!waiting && self != Self::Instructions).then(|| self.unsaved(1)),
            ..Default::default()
        }
    }

    fn unsaved(self, generation: u64) -> FieldError {
        use crate::yours::SendWith;
        let (label, submit) = match self {
            Self::Name => ("Name", SendWith::Return),
            Self::Job => ("Description", SendWith::Return),
            Self::Instructions => ("Job", SendWith::CommandReturn),
        };
        FieldError { generation, message: bot_words::unsaved_edit(label, submit.title()) }
    }

    fn forget(self, bot: &str, text: &str, cx: &mut App) {
        let slot = self.slot(bot);
        if slot.read(cx).is_some_and(|stored| stored.words == text) {
            self.keep(bot, None, None, cx);
        }
    }
}

struct FieldSave {
    owner: Option<String>,
    text: String,
    generation: u64,
}

#[derive(Clone, PartialEq)]
struct ProfileHold {
    // The computer that answered Held, not the destination. Empty for the local computer.
    peer: String,
    text: String,
    status: PeerStatus,
}

#[derive(Clone, PartialEq)]
enum PeerStatus {
    Unknown,
    Waiting(Box<Held>),
    Released,
}

#[derive(Default)]
struct FieldDraft {
    saved: Option<String>,
    /// What was saved as the draft was begun (none: a draft from before this was kept).
    base: Option<String>,
    /// The job changed where it was written on: both, to pick from.
    conflict: Option<Box<JobChanged>>,
    /// What a box holds for the bot's computer: from a Held (202) answer, then as the box
    /// lists it. Its words stay in the field's unsent slot until that computer has them, so a
    /// refusal later (even after a restart) never loses them, and they're never sent again
    /// by themselves.
    held: Option<ProfileHold>,
    text: String,
    generation: u64,
    clean_generation: u64,
    queued: Option<FieldSave>,
    pending: Option<FieldSave>,
    error: Option<FieldError>,
}

struct FieldError {
    generation: u64,
    message: String,
}

impl FieldDraft {
    fn refused(&mut self, key: ProfileField, id: &str, cx: &mut App) {
        key.keep_hold(id, None, cx);
        if self.held.take().is_some_and(|hold| self.text == hold.text) {
            self.error = Some(key.unsaved(self.generation));
        }
    }

    /// What the field goes back to: a save on its way, then what a box holds for the bot's
    /// computer, then what's saved there (none: not known yet).
    fn baseline(&self) -> Option<&str> {
        self.pending.as_ref().map(|save| save.text.as_str())
            .or_else(|| self.held.as_ref().map(|hold| hold.text.as_str()))
            .or(self.saved.as_deref())
    }
}

type ProfileDraft = [FieldDraft; 3];

/// What a setting is, where that couldn't be read. (The line under them says so, with Try Again.)
const NOT_LOADED: &str = "Not loaded";

/// The Bots area's main view.
pub struct BotsView {
    client: BoxClient,
    /// Runs on, as the nearest box says it, and when (for when an away one was last seen).
    runs_on: Vec<kuvo_box::models::RunsOnComputer>,
    runs_on_now: f64,
    moves: Option<Entity<crate::moves::MovesView>>,
    /// The bots whose computer is being woken for their move, which says so itself.
    waking_to_move: HashSet<String>,
    live: bool,
    said: Reading<BotsSaid>,
    shown: Shown,
    overview: overview::Overview,
    sandbox_bots: crate::bot_face::SandboxBots,
    /// The computers being woken for something asked here, by their keys.
    waking: std::collections::HashSet<String>,
    /// What's shown is shown by the window itself, not as the user picks it.
    by_itself: bool,
    /// Sessions from a computer that predates the full page.
    templates: Reading<Templates>,
    offered: Reading<Offered>,
    /// Rows with a change on its way, and what they say meanwhile.
    busy: Vec<(String, String)>,
    /// What the box last refused of a row's change, over the page until closed.
    problem: Option<String>,
    editor: Option<Sheet>,
    /// The editor’s change is on its way; and why the box turned the last one down.
    saving: bool,
    edit_error: Option<String>,
    /// Drafts outlive the shared text fields when the user switches bots.
    profiles: HashMap<String, ProfileDraft>,
    memory_drafts: HashMap<memory::FileKey, memory::MemoryDraft>,
    toasted: Option<memory::Toasted>,
    /// Notes on their way to the trash or back, by their removals' IDs.
    removals: HashMap<String, memory::Removal>,
    /// Looks through a bot's notes.
    find: Entity<TextField>,
    /// As wide as the page was last drawn.
    page_width: std::rc::Rc<std::cell::Cell<gpui::Pixels>>,
    /// What's selected in the open notes.
    selection: kuvo_ui::selection::SelectionState,
    text_focus: FocusHandle,
    profile_shown: Option<String>,
    watching_profile_focus: bool,
    name: Entity<TextField>,
    line: Entity<TextField>,
    details: Entity<TextField>,
    personality_name: Entity<TextField>,
    personality_description: Entity<TextField>,
    /// New Bot, once it has been opened: what's written in it stays until its bot is made.
    new_bot: Option<(Entity<NewBotPage>, [Subscription; 3])>,
    /// What takes the keyboard as it's next drawn.
    wants_focus: Option<FocusHandle>,
    sheet_focus: FocusHandle,
    this_box: String,
    now: Option<f64>,
    items: Vec<Item>,
    list: ListState,
    focus: FocusHandle,
    #[cfg(feature = "stand-in")]
    held_reads: HashMap<String, async_channel::Receiver<()>>,
    tasks: HashMap<String, Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BotsEvent> for BotsView {}

impl Focusable for BotsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BotsView {
    fn move_source(&self, id: &str) -> Option<crate::moves::RemoteSource> {
        let Reading::Ready(said) = &self.said else { return None };
        crate::moves::RemoteSource::of(said.elsewhere.iter().find(|bot| bot.id == id)?)
    }

    pub fn set_moves(&mut self, moves: Entity<crate::moves::MovesView>, cx: &mut Context<Self>) {
        self._subscriptions.push(cx.observe(&moves, |this, moves, cx| {
            let waking = moves.read(cx).waking_bots();
            if std::mem::replace(&mut this.waking_to_move, waking.clone()) != waking {
                this.rebuild(cx);
            }
            cx.notify();
        }));
        self.moves = Some(moves);
    }

    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> BotsView {
        let name = cx.new(|cx| TextField::new(cx).inline().placeholder("Name"));
        let line = cx.new(|cx| TextField::new(cx).inline().placeholder("Describe what your bot does"));
        let details = cx.new(|cx| {
            TextField::new(cx)
                .in_frame()
                .multi_line(4, 24)
                .markdown_source()
                .submits_on_enter(false)
                .placeholder("What to do, when to do it, and what to report")
        });
        let find = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Find a note"));
        let personality_name = cx.new(|cx| TextField::new(cx).placeholder("Name"));
        let personality_description = cx.new(|cx| TextField::new(cx).multi_line(4, 10).placeholder("Description"));
        let subscriptions = vec![
            cx.subscribe(&name, |this: &mut BotsView, _, event: &TextFieldEvent, cx| this.profile_key(ProfileField::Name, event, cx)),
            cx.subscribe(&line, |this: &mut BotsView, _, event: &TextFieldEvent, cx| this.profile_key(ProfileField::Job, event, cx)),
            cx.subscribe(&details, |this: &mut BotsView, _, event: &TextFieldEvent, cx| this.job_key(event, cx)),
            cx.subscribe(&find, |this: &mut BotsView, _, event: &TextFieldEvent, cx| this.find_key(event, cx)),
            cx.subscribe(&personality_name, |this: &mut BotsView, _, event: &TextFieldEvent, cx| this.editor_key(event, cx)),
            cx.subscribe(&personality_description, |this: &mut BotsView, _, event: &TextFieldEvent, cx| this.editor_key(event, cx)),
        ];
        let mut view = BotsView {
            client,
            runs_on: Vec::new(),
            runs_on_now: 0.0,
            moves: None,
            waking_to_move: HashSet::new(),
            live,
            said: Reading::NotYet,
            shown: Shown::Nothing,
            overview: overview::Overview::default(),
            sandbox_bots: Default::default(),
            waking: Default::default(),
            by_itself: false,
            templates: Reading::NotYet,
            offered: Reading::NotYet,
            busy: Vec::new(),
            problem: None,
            editor: None,
            saving: false,
            edit_error: None,
            profiles: HashMap::new(),
            memory_drafts: HashMap::new(),
            toasted: None,
            removals: HashMap::new(),
            find,
            page_width: Default::default(),
            selection: Default::default(),
            text_focus: cx.focus_handle(),
            profile_shown: None,
            watching_profile_focus: false,
            name,
            line,
            details,
            personality_name,
            personality_description,
            new_bot: None,
            wants_focus: None,
            sheet_focus: cx.focus_handle(),
            this_box: crate::launch::HERE.into(),
            now: None,
            items: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            focus: cx.focus_handle(),
            #[cfg(feature = "stand-in")]
            held_reads: HashMap::new(),
            tasks: HashMap::new(),
            _subscriptions: subscriptions,
        };
        view.rebuild(cx);
        let sized = kuvo_ui::theme::remeasure_on_text_size(&view.list, cx);
        view._subscriptions.push(sized);
        view
    }

    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    /// The sheet open, if one is.
    pub fn sheet(&self) -> Option<&Sheet> {
        self.editor.as_ref()
    }

    /// The field a name is typed in (Rename's), and a job's line and its details.
    pub fn name_field(&self) -> &Entity<TextField> {
        &self.name
    }

    /// New Bot, as it was left.
    pub fn new_bot(&mut self, cx: &mut Context<Self>) -> Entity<NewBotPage> {
        if let Some((page, _)) = &self.new_bot {
            return page.clone();
        }
        let (client, live) = (self.client.clone(), self.live);
        let page = cx.new(|cx| NewBotPage::new(client, live, cx));
        let made = cx.subscribe(&page, |this: &mut BotsView, _, made: &BotMade, cx| {
            cx.emit(BotsEvent::Changed);
            // (Gone elsewhere while it was made, you stay there.)
            cx.emit(BotsEvent::Made { made: Box::new(made.clone()), open: this.shown == Shown::New });
        });
        let drawn = cx.observe(&page, |_, _, cx| cx.notify());
        let composer = page.read(cx).composer().clone();
        let plans = cx.subscribe(&composer, |_: &mut BotsView, _, event: &crate::composer::ComposerEvent, cx| {
            if let crate::composer::ComposerEvent::Plans(asked) = event {
                cx.emit(BotsEvent::Plans(asked.clone()));
            }
        });
        self.new_bot = Some((page.clone(), [made, drawn, plans]));
        page.update(cx, |page, cx| page.set_runs_on(self.runs_on.clone(), self.runs_on_now, cx));
        self.tell_new_bot(cx);
        page
    }

    /// The looks New Bot doesn't open with: your other bots', wherever they live.
    fn tell_new_bot(&self, cx: &mut Context<Self>) {
        let Some((page, _)) = &self.new_bot else { return };
        let looks = match &self.said {
            Reading::NotYet => return,
            Reading::Failed(_) => Vec::new(),
            Reading::Ready(said) => said.bots.iter().map(|bot| &bot.look).chain(said.elsewhere.iter().filter_map(|bot| bot.look.as_ref())).map(|look| (look.color.clone(), look.shape.clone())).collect(),
        };
        page.update(cx, |page, cx| page.set_taken(looks, cx));
    }

    pub fn job_fields(&self) -> (&Entity<TextField>, &Entity<TextField>) {
        (&self.line, &self.details)
    }

    pub fn set_now(&mut self, now: f64) {
        self.now = Some(now);
    }

    pub fn set_this_box(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.this_box != name {
            self.this_box = name.to_owned();
            self.rebuild(cx);
        }
    }

    pub fn set_runs_on(&mut self, computers: Vec<kuvo_box::models::RunsOnComputer>, now: f64, cx: &mut Context<Self>) {
        self.runs_on_now = now;
        if self.runs_on == computers {
            return;
        }
        // A bot may be here while its incomplete section depends on another
        // computer. The owner's own reachability doesn't change in that case.
        let returned = self.partial_page() && computers.iter().any(|row| {
            !row.here && !row.away && !row.updating
                && !self.runs_on.iter().any(|old| old.computer.id == row.computer.id && !old.away && !old.updating)
        });
        self.runs_on = computers;
        if let Some((page, _)) = &self.new_bot {
            page.update(cx, |page, cx| page.set_runs_on(self.runs_on.clone(), now, cx));
        }
        if returned {
            self.read_overview(cx);
        }
        self.rebuild(cx);
    }

    pub(crate) fn new_bot_destination<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.new_bot.as_ref().filter(|_| self.shown == Shown::New)?.0.read(cx).runs_on(cx)
    }

    fn now(&self) -> f64 {
        self.now.unwrap_or_else(time::now_ms)
    }

    /// The box's bots, as the sidebar read them.
    pub fn set_said(&mut self, said: Reading<BotsSaid>, cx: &mut Context<Self>) {
        if self.said != said {
            let (before, session, away) = (self.owner().cloned(), self.shown_session(), self.unreached());
            self.said = said;
            if matches!(self.shown, Shown::Elsewhere(_)) && before.as_ref() != self.owner() {
                // Its computer went or came back: what an earlier read came to says nothing now.
                let reach = |bot: &Elsewhere| (bot.computer_key.clone(), bot.session.clone(), bot.away, bot.updating);
                let reached = before.as_ref().map(reach) == self.owner().map(reach);
                if !reached && self.snapshot().is_none() {
                    self.forget_trouble();
                }
                // A sidebar row can acquire a different owner without going through show().
                let identity = |bot: &Elsewhere| (bot.computer_key.clone(), bot.session.clone());
                if before.as_ref().map(identity) != self.owner().map(identity) {
                    self.overview.memory = Default::default();
                }
                // A first read on its way goes on: a bot always at work changes its row faster
                // than a slow computer answers.
                if !reached || !self.overview.reading || self.snapshot().is_some() {
                    self.read(cx);
                }
            } else if session != self.shown_session() {
                self.want_notes(cx);
            } else if matches!(self.shown, Shown::Bot(_)) && !self.overview.reading && self.job_elsewhere() {
                self.read_overview(cx);
            }
            if away && !self.unreached() {
                self.notes_back();
            }
            self.forget_woken();
            // A bot that disappeared from the list can no longer be edited.
            if matches!(self.shown, Shown::Bot(_) | Shown::Elsewhere(_)) && self.subject().is_none() && self.editor.is_some() && !self.saving {
                self.editor = None;
                self.edit_error = None;
                self.wants_focus = Some(self.focus.clone());
            }
            self.tell_new_bot(cx);
            self.rebuild(cx);
        }
    }

    /// Whether what's shown from now on is shown by the window itself, not as the user picks it.
    pub(crate) fn set_by_itself(&mut self, by_itself: bool) {
        self.by_itself = by_itself;
    }

    /// Shows what the sidebar's row `key` names (none: nothing picked), reading what it's drawn from.
    pub fn show(&mut self, key: Option<&str>, cx: &mut Context<Self>) {
        let shown = match key.and_then(|key| key.split_once(':')) {
            Some(("bot", id)) => Shown::Bot(id.to_owned()),
            Some(("elsewhere", id)) => Shown::Elsewhere(id.to_owned()),
            _ if key == Some("new") => Shown::New,
            _ => Shown::Nothing,
        };
        if self.shown != shown {
            self.queue_profile(&ProfileField::INLINE, false, cx);
            self.leave_note(cx);
            self.toasted = self.toasted.take().filter(memory::Toasted::stays);
            self.find.update(cx, |field, cx| field.set_text("", cx));
            self.selection.clear();
            self.profile_shown = None;
            if let Some(editor) = &self.editor {
                self.disable_editor_fields(editor, false, cx);
                self.wants_focus = None;
            }
            let mut cache = std::mem::take(&mut self.overview.cache);
            cache.retain(|(computer, _), _| !computer.is_empty());
            let notes = std::mem::take(&mut self.overview.notes);
            // Only cached pages and notes survive a switch. What's open and any pending read
            // belong to the previous bot, even if its reply is still on the way.
            self.overview = overview::Overview { cache, notes, opened: !self.by_itself, ..Default::default() };
            self.stop_waiting();
            self.templates=Reading::NotYet;
            self.offered=Reading::NotYet;
            self.shown = shown;
            self.problem = None;
            self.editor = None;
            self.edit_error = None;
            // (A change still on its way answers for its own bot, not for what's shown now.)
            self.saving = false;
            self.list.scroll_to(gpui::ListOffset::default());
        }
        self.read(cx);
        self.rebuild(cx);
    }

    /// Reads what the page shown is drawn from (again, each time it's shown).
    pub fn read(&mut self, cx: &mut Context<Self>) {
        match self.shown.clone() {
            Shown::Bot(id) | Shown::Elsewhere(id) => {
                self.read_profile_holds(&id, cx);
                self.read_overview(cx);
                self.want_notes(cx);
                self.need_offers(cx);
            }
            Shown::New => {
                let page = self.new_bot(cx);
                page.update(cx, |page, cx| page.show(cx));
            }
            Shown::Nothing => {}
        }
    }

    /// A bot's page needs what's offered only in its Settings, and once.
    fn need_offers(&mut self, cx: &mut Context<Self>) {
        let here = matches!((&self.templates, &self.offered), (Reading::Ready(_), Reading::Ready(_)));
        if self.overview.tab == overview::Tab::Settings && !here && !self.unreached() {
            self.read_offers(cx);
        }
    }

    /// What a bot can be here: its looks and personalities, and the models offered.
    fn read_offers(&mut self, cx: &mut Context<Self>) {
        let client = self.owner_client();
        self.run_on(client.clone(), "read-templates", |client| client.bot_templates(), |this, read, _| this.templates = reading(read, &this.templates), cx);
        self.run_on(client, "read-offered", |client| client.offered_models(None, None), |this, read, _| this.offered = reading(read, &this.offered), cx);
    }

    /// Let tests and shots deliver the looks and the models a bot can have independently.
    #[cfg(feature = "stand-in")]
    pub fn hold_offers(&mut self) -> [async_channel::Sender<()>; 2] {
        ["read-templates", "read-offered"].map(|key| self.hold_read(key))
    }

    /// Try Again pressed.
    #[cfg(feature = "stand-in")]
    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        self.act(Act::TryAgain, cx);
    }

    #[cfg(feature = "stand-in")]
    pub fn hold_page_read(&mut self) -> async_channel::Sender<()> {
        self.hold_read("read-page")
    }

    /// The next read of the bot's notes ("read-notes"), or of its page, answers once it's let go.
    #[cfg(feature = "stand-in")]
    pub fn hold_read(&mut self, name: &str) -> async_channel::Sender<()> {
        let (release, wait) = async_channel::bounded(1);
        self.held_reads.insert(name.into(), wait);
        release
    }

    /// Runs `work` against `client` (a computer's box), in the app off this thread, in tests and
    /// shots at once, and hands what it came to to `then`. A newer one under the same name replaces
    /// an older.
    fn run_on<T: Send + 'static>(&mut self, client: BoxClient, name: impl Into<String>, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut BotsView, T, &mut Context<BotsView>) + 'static, cx: &mut Context<Self>) {
        let name = name.into();
        #[cfg(feature = "stand-in")]
        let wait = self.held_reads.remove(name.split_once('/').filter(|(what, _)| matches!(*what, "remove" | "restore")).map_or(name.as_str(), |(what, _)| what));
        #[cfg(not(feature = "stand-in"))]
        let wait: Option<async_channel::Receiver<()>> = None;
        if let Some(wait) = wait {
            // (A read held for the test to let through: the stand-in answers at once, and the
            // answer waits for it.)
            let task = cx.spawn(async move |this, cx| {
                let done = work(&client);
                let _ = wait.recv().await;
                this.update(cx, |this, cx| {
                    then(this, done, cx);
                    this.rebuild(cx);
                })
                .ok();
            });
            self.tasks.insert(name, task);
            return;
        }
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            move || work(&client),
            move |this, done, cx| {
                then(this, done, cx);
                this.rebuild(cx);
            },
        );
        if let Some(task) = started.into_task() {
            self.tasks.insert(name, task);
        }
    }

    // MARK: What's shown

    fn bots(&self) -> Option<&BotsSaid> {
        match &self.said {
            Reading::Ready(said) => Some(said),
            _ => None,
        }
    }

    /// The bot shown, as the box lists it.
    pub fn bot(&self) -> Option<&Bot> {
        let Shown::Bot(id) = &self.shown else { return self.snapshot().map(|page|&page.bot) };
        self.bots()?.bots.iter().find(|bot| &bot.id == id)
    }

    /// The bot shown that lives on another computer, as it's drawn.
    fn there(&self, id: &str) -> Option<There> {
        self.bots()?.elsewhere.iter().find(|bot| bot.id == id).map(There::of)
    }

    /// The bot shown that lives on another computer, where one of your computers lists it now.
    fn listed_there(&self, id: &str) -> Option<&Elsewhere> {
        self.bots()?.elsewhere.iter().find(|bot| bot.id == id && !bot.unlisted)
    }

    /// The creature the page's faces are: the bot shown (the same as its other copies).
    fn face_key(&self) -> String {
        self.subject().map(|(id, ..)| id).unwrap_or_else(|| "new-bot".to_owned())
    }

    /// The bot a sheet is about: the one shown, here or on another computer, where the box lists
    /// it. Its id, its name and its look.
    fn subject(&self) -> Option<(String, String, Option<Look>)> {
        if let Some(bot) = self.bot() {
            return Some((bot.id.clone(), bot.name.clone(), Some(bot.look.clone())));
        }
        match &self.shown {
            Shown::Bot(_) => None,
            Shown::Elsewhere(id) => self.listed_there(id).map(|bot| (bot.id.clone(), There::of(bot).name, bot.look.clone())),
            Shown::Nothing | Shown::New => None,
        }
    }

    /// What deleting the bot shown takes with it, in the box's words: what its confirm shows.
    pub fn deletes(&self) -> Vec<DeleteLine> {
        match &self.shown {
            Shown::Bot(_) => self.bot().map(|bot| bot.deletes.clone()),
            Shown::Elsewhere(id) => self.listed_there(id).map(|bot| bot.deletes.clone()),
            Shown::Nothing | Shown::New => None,
        }
        .unwrap_or_default()
    }

    fn held(&self, bot: &str) -> Option<&Held> {
        self.bots()?.held.iter().find(|held| held.bot == bot)
    }

    fn refused(&self, bot: &str) -> Vec<&Refused> {
        self.bots().map(|said| said.refused.iter().filter(|refused| refused.bot == bot).collect()).unwrap_or_default()
    }

    fn templates(&self) -> Option<&Templates> {
        match &self.templates {
            Reading::Ready(templates) => Some(templates),
            _ => None,
        }
    }

    /// The models offered, as the box last said them (the model picker's).
    pub(crate) fn offered_models(&self) -> Option<&Offered> {
        self.offered()
    }

    /// Your stars as a picker changed them, kept for the next one opened.
    pub(crate) fn keep_starred(&mut self, starred: Vec<kuvo_box::models::Starred>) {
        if let Reading::Ready(offered) = &mut self.offered {
            offered.starred = Some(starred);
        }
    }

    fn offered(&self) -> Option<&Offered> {
        match &self.offered {
            Reading::Ready(offered) => Some(offered),
            _ => None,
        }
    }

    /// What `bot`'s row `key` says while its change is on its way.
    fn busy(&self, bot: &str, key: &str) -> Option<&str> {
        let key = format!("{bot}/{key}");
        self.busy.iter().find(|(busy, _)| *busy == key).map(|(_, words)| words.as_str())
    }

    /// A model’s name, as the list of models offered names it.
    fn model_name(&self, model: &ModelRef) -> Option<String> {
        self.offered()?.models.iter().find(|each| each.is(model)).map(|each| each.name.clone())
    }

    /// A project's name, as New Bot's list names it (else its folder's).
    fn project_name(&self, directory: &str) -> String {
        self.templates()
            .and_then(|templates| templates.projects.iter().find(|project| project.directory == directory))
            .map(|project| project.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| directory.trim_end_matches('/').rsplit('/').next().unwrap_or(directory).to_owned())
    }

    /// Works the page's items out again, from what it's drawn from now.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.keep_unsent_drafts();
        self.sync_profile(cx);
        self.sync_job();
        self.sync_memory(cx);
        let items = match self.shown.clone() {
            Shown::Nothing => self.nothing_items(),
            Shown::Bot(id) => self.bot_items(&id, cx),
            Shown::Elsewhere(id) => self.elsewhere_items(&id, cx),
            // (New Bot is a view of its own.)
            Shown::New => Vec::new(),
        };
        // Only the items that changed are laid out again; the rest keep their places and the
        // page keeps its scroll.
        if items != self.items {
            let start = self.items.iter().zip(&items).take_while(|(old, new)| old == new).count();
            let tail = self.items[start..].iter().rev().zip(items[start..].iter().rev()).take_while(|(old, new)| old == new).count();
            self.list.splice(start..self.items.len() - tail, items.len() - tail - start);
            self.items = items;
        }
        let ready: Vec<_> = self.profiles.iter()
            .filter(|(id, fields)| !self.change_pending(id) && fields.iter().any(|field| field.queued.is_some()))
            .map(|(id, _)| id.clone()).collect();
        if !ready.is_empty() {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                view.update(cx, |this, cx| {
                    for id in ready {
                        this.drain_profile(&id, cx);
                    }
                }).ok();
            });
        }
        cx.notify();
    }

    fn nothing_items(&self) -> Vec<Item> {
        match &self.said {
            Reading::NotYet => vec![Item::Note { key: "bots-loading".into(), words: "Loading bots…".into(), busy: true }, Item::End],
            Reading::Failed(_) => vec![Item::Failed { key: "bots-failed".into(), words: "Couldn’t load bots.".into() }, Item::End],
            Reading::Ready(said) => vec![Item::Empty { none: said.bots.is_empty() }, Item::End],
        }
    }

    fn bot_items(&self, id: &str, cx: &App) -> Vec<Item> {
        let Some(bot) = self.bot() else {
            return match &self.said {
                Reading::NotYet => vec![Item::Note { key: "bots-loading".into(), words: "Loading bots…".into(), busy: true }, Item::End],
                Reading::Failed(_) => vec![Item::Failed { key: "bots-failed".into(), words: "Couldn’t load bots.".into() }, Item::End],
                // Gone from the box's list since it was picked (deleted or moved, from anywhere).
                Reading::Ready(_) => vec![Item::Note { key: "bot-gone".into(), words: format!("This bot isn’t on {} any more.", self.this_box), busy: false }, Item::End],
            };
        };
        if bot.unfinished {
            let computer = bot.machine.clone().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| self.this_box.clone());
            return self.unfinished_items(id, &bot.name, Some(bot.look.clone()), &computer);
        }
        self.overview_items(bot, cx)
    }

    /// A bot whose making never finished (no description in its folder, here or on `computer`):
    /// said so, with only Delete, which clears it away.
    fn unfinished_items(&self, id: &str, name: &str, look: Option<Look>, computer: &str) -> Vec<Item> {
        let mut items = vec![Item::ElsewhereHead { key: id.to_owned(), name: name.to_owned(), look, line: format!("Unfinished · Lives on {computer}") }];
        items.extend(self.notices(id));
        items.push(Item::Note { key: "bot-unfinished".into(), words: "Making this bot didn’t finish. Delete it to clear it away.".into(), busy: false });
        items.push(Item::Row(Box::new(delete_row(name))));
        items.push(Item::End);
        items
    }

    /// What's held for `bot` on another computer, and what one refused of it, as the box says them.
    fn notices(&self, bot: &str) -> Vec<Item> {
        let mut items = Vec::new();
        if matches!(self.reach(), overview::Reach::Away | overview::Reach::Updating) && self.profiles.get(bot).is_some_and(|fields| fields.iter().any(|field| {
            field.generation != field.clean_generation
                && field.pending.as_ref().is_none_or(|save| save.generation != field.generation)
        })) {
            items.push(Item::Notice {
                key: "bot-edit-error".into(),
                tone: Tone::Refused,
                title: "You have unsaved edits.".into(),
                words: "When the computer reconnects, open Settings to try again.".into(),
            });
        }
        let peer_hold = || self.profiles.get(bot)?.iter().find_map(|field| match &field.held.as_ref()?.status {
            PeerStatus::Waiting(held) => Some(held.as_ref()),
            _ => None,
        });
        // (A change to a computer that sleeps counts already: it goes along when that's next awake.)
        if let Some(held) = self.held(bot).or_else(peer_hold).filter(|held| held.waits.is_some() || !self.sleeps(bot)) {
            // Why it waits though its computer answers, where the box says so, as it says it.
            let words = if let Some(waits) = &held.waits {
                waits.clone()
            } else if held.delete {
                "It’s deleted once that computer is back.".to_owned()
            } else {
                // (Each field by the box's own name for it: name, look, job, personality, model.)
                let fields = held.fields();
                match fields.as_slice() {
                    [] => "Your changes go to it once that computer is back.".to_owned(),
                    fields => format!("Your changes to its {} go to it once that computer is back.", listed(fields)),
                }
            };
            items.push(Item::Notice { key: "bot-held".into(), tone: Tone::Waiting, title: format!("Waiting for {}", computer_name(&held.computer)), words });
        }
        for (ix, refused) in self.refused(bot).into_iter().enumerate() {
            // The box's own words for why, as they are.
            items.push(Item::Notice { key: format!("bot-refused-{ix}"), tone: Tone::Refused, title: format!("{} didn’t take a change", capitalized(computer_name(&refused.computer))), words: refused.message.clone() });
        }
        items
    }

    fn computer_row(bot: &str, computer: &str, source: Option<crate::moves::RemoteSource>, can_move: bool) -> Row {
        let control = if can_move {
            Control::MoveTo { bot: bot.to_owned(), computer: computer.to_owned(), source }
        } else {
            Control::Text(computer.to_owned())
        };
        Row { key: "bot-lives".into(), title: "Computer".into(), detail: String::new(), control }
    }

    fn personality_row(&self, bot: &Bot) -> Row {
        let (name, description) = match (&self.templates, &bot.personality) {
            (_, None) => (OWN_WAY.into(), OWN_WAY_DESCRIPTION.into()),
            (Reading::NotYet, Some(_)) if self.unreached() => (String::new(), format!("Its name shows when {} is back.", computer_name(&self.computer(bot)))),
            (Reading::NotYet, Some(_)) => Default::default(),
            (Reading::Failed(_), Some(_)) => (NOT_LOADED.into(), String::new()),
            (Reading::Ready(templates), Some(id)) => templates.personalities.iter()
                .find(|each| &each.id == id)
                .map(|each| (each.name.clone(), each.description.clone()))
                .unwrap_or_else(|| ("Personality unavailable".into(), "Choose another personality.".into())),
        };
        let control = if self.is_busy("bot-personality") {
            Control::Busy("Saving…".into())
        } else if matches!(self.templates, Reading::NotYet) && bot.personality.is_some() && !self.unreached() {
            Control::Busy("Loading…".into())
        } else if let Some(templates) = self.templates().filter(|_| self.can_open_editor()) {
            let mut choices = vec![(OWN_WAY.into(), OWN_WAY_DESCRIPTION.into(), Act::SetPersonality(None), bot.personality.is_none())];
            choices.extend(templates.personalities.iter().map(|choice| {
                let selected = bot.personality.as_ref() == Some(&choice.id);
                (choice.name.clone(), choice.description.clone(), Act::SetPersonality(Some(choice.id.clone())), selected)
            }));
            if self.editable_personality().is_some() {
                choices.push(("Edit personality…".into(), String::new(), Act::EditPersonality, false));
            }
            Control::Menu { shown: name, choices, personality: true }
        } else {
            Control::Text(name)
        };
        Row { key: "bot-personality".into(), title: "Personality".into(), detail: description, control }
    }

    fn setting_rows(&self, bot: &Bot) -> Vec<Row> {
        let busy_or = |key: &str, control: Control| match self.busy(&bot.id, key) {
            Some(words) => Control::Busy(words.to_owned()),
            None => control,
        };
        let locked = self.read_only() || self.unreached() || self.editor.is_some() || self.change_pending(&bot.id);
        // (In its box's words, once that has read its provider's models.)
        let model_label = bot.model_words.clone().unwrap_or_else(|| match &bot.model {
            // COMPAT(2027-03-11): a box from before `modelWords` leaves it out. Goes with the app's other old-box fallbacks.
            Some(model) => {
                let has_efforts = self.offered().is_some_and(|catalog| catalog.models.iter().any(|offered| offered.is(model) && !offered.efforts.is_empty()));
                let name = self.model_name(model).unwrap_or_else(|| bot_words::NO_MODEL_THERE.into());
                bot_words::model(&name, model.variant.as_deref(), has_efforts)
            }
            None => bot_words::NO_MODEL.into(),
        });
        // Its model, among those the box offers.
        let model = match (&self.offered, &bot.model) {
            (Reading::NotYet, _) if self.unreached() => Control::Text(model_label),
            (Reading::NotYet, _) => Control::Busy("Loading…".into()),
            (Reading::Ready(_), _) if locked => Control::Text(model_label),
            (Reading::Ready(_), model) => Control::Model { shown: model_label, current: model.clone() },
            (Reading::Failed(_), _) => Control::Text(bot.model_words.clone().unwrap_or_else(|| NOT_LOADED.into())),
        };
        let source = self.move_source(&bot.id);
        let can_move = !self.read_only() && (self.owner().is_none() || source.is_some());
        let mut rows = vec![
            Row { key: "bot-model".into(), title: "Model".into(), detail: String::new(), control: busy_or("bot-model", model) },
            self.personality_row(bot),
            Self::computer_row(&bot.id, &self.computer(bot), source, can_move),
        ];
        // (One in a folder of its own has nothing to say here.)
        if let Some(folder) = &bot.project {
            rows.push(Row { key: "bot-works".into(), title: "Works in".into(), detail: String::new(), control: Control::Text(self.project_name(folder)) });
        }
        rows
    }

    fn elsewhere_items(&self, id: &str, cx: &App) -> Vec<Item> {
        let Some(there) = self.there(id) else {
            return match &self.said {
                Reading::NotYet => vec![Item::Note { key: "bots-loading".into(), words: "Loading bots…".into(), busy: true }, Item::End],
                Reading::Failed(_) => vec![Item::Failed { key: "bots-failed".into(), words: "Couldn’t load bots.".into() }, Item::End],
                // No computer lists it now, and nothing waits for it: deleted, or it went through.
                Reading::Ready(_) => vec![Item::Note { key: "elsewhere-done".into(), words: "None of your computers lists this bot now.".into(), busy: false }, Item::End],
            };
        };
        if let Some(bot)=self.bot(){return self.overview_items(bot, cx)}
        let computer = there.computer.clone();
        if there.unfinished && there.listed {
            return self.unfinished_items(id, &there.name, there.look.clone(), &computer);
        }
        if there.listed {
            return self.unread_items(&there, cx);
        }
        let mut items = vec![Item::ElsewhereHead {
            key: id.to_owned(),
            name: there.name.clone(),
            look: there.look.clone(),
            line: if there.job.is_empty() { format!("Lives on {computer}") } else { format!("{} · Lives on {computer}", there.job) },
        }];
        items.extend(self.notices(id));
        items.push(Item::Note { key: "elsewhere-note".into(), words: format!("{computer} hasn’t told {} about this bot.", self.this_box), busy: false });
        items.push(Item::End);
        items
    }

    // MARK: Changes

    fn set_busy(&mut self, key: &str, words: &str) {
        self.busy.retain(|(busy, _)| busy != key);
        self.busy.push((key.to_owned(), words.to_owned()));
    }

    fn done(&mut self, key: &str) {
        self.busy.retain(|(busy, _)| busy != key);
    }

    /// The first look the box offers, for a bot it gave none.
    fn first_look(&self) -> Option<Look> {
        let looks = &self.templates()?.looks;
        Some(Look { color: looks.colors.first()?.clone(), shape: looks.shapes.first()?.clone(), face: looks.faces.first()?.clone(), material: None })
    }

    /// Whether a change is on its way for this row of the bot shown.
    fn is_busy(&self, key: &str) -> bool {
        self.bot().is_some_and(|bot| self.busy(&bot.id, key).is_some())
    }

    /// What a control asked for.
    pub fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        if self.client.gate().is_held() && act == Act::New {
            return;
        }
        if matches!(act, Act::EditLook | Act::EditPersonality) && !self.can_open_editor() || act == Act::Delete && !self.can_delete() {
            return;
        }
        // Replies carry the whole bot. Let one settings change finish before sending another.
        if matches!(act, Act::SetPersonality(_) | Act::SetModel(_) | Act::SetEffort(_)) {
            if self.editor.is_some() || self.bot().is_some_and(|bot| self.change_pending(&bot.id)) {
                return;
            }
        }
        if self.unreached() && matches!(act, Act::SetModel(_) | Act::SetEffort(_)) || matches!(act, Act::SetPersonality(_)) && !self.takes_picks() || self.read_only() && act == Act::Rename {
            return;
        }
        match act {
            Act::Chat => {
                if let Some(bot) = self.bot() {
                    cx.emit(BotsEvent::Chat { bot: bot.id.clone(), session: bot.session.clone(), draft: None });
                }
            }
            Act::OpenSession(session) => cx.emit(BotsEvent::Session(session)),
            Act::Rename => {
                self.wants_focus = Some(self.name.focus_handle(cx));
            }
            Act::EditLook => {
                // From the look it has; a bot elsewhere whose computer said none, the box's first.
                let Some(look) = self.subject().and_then(|(_, _, look)| look.or_else(|| self.first_look())) else { return };
                self.open_editor(Sheet::Look { look }, None);
                if !matches!(self.templates, Reading::Ready(_)) {
                    self.read_offers(cx);
                }
            }
            Act::EditPersonality => {
                let Some(personality) = self.editable_personality().cloned() else { return };
                self.personality_name.update(cx, |field, cx| field.set_text(personality.name.clone(), cx));
                self.personality_description.update(cx, |field, cx| field.set_text(personality.description.clone(), cx));
                self.open_editor(Sheet::Personality(personality), Some(self.personality_name.focus_handle(cx)));
            }
            Act::SetEffort(effort) => self.change("bot-effort", BotChange { effort: Some(effort), ..BotChange::default() }, cx),
            Act::SetPersonality(personality) => {
                self.change("bot-personality", BotChange { personality: Some(personality), ..BotChange::default() }, cx);
            }
            Act::SetModel(mut model) => {
                let effort = model.variant.take().map(Some);
                self.change("bot-model", BotChange { model: Some(model), effort, ..BotChange::default() }, cx);
            }
            Act::Delete => self.open_editor(Sheet::Delete, None),
            Act::New => cx.emit(BotsEvent::Select(Some("new".into()))),
            // (Its area reads the list and this page again.)
            Act::TryAgain => {
                self.overview.retrying = self.page_trouble().is_some();
                (self.overview.opened, self.overview.woken) = (true, false);
                self.stop_waiting();
                self.read(cx);
                cx.emit(BotsEvent::Changed);
            }
        }
        self.rebuild(cx);
    }

    fn editable_personality(&self) -> Option<&Personality> {
        let id = self.bot()?.personality.as_ref()?;
        self.templates()?.personalities.iter().find(|choice| choice.custom && &choice.id == id)
    }

    /// Whether its computer takes a look or a personality now, or this one keeps it until that's
    /// awake.
    fn takes_picks(&self) -> bool {
        matches!(self.reach(), overview::Reach::There | overview::Reach::Asleep | overview::Reach::Waking)
    }

    /// Whether its look or personality can be picked now, from what its computer offers (or last
    /// offered, for one that sleeps).
    fn can_open_editor(&self) -> bool {
        self.takes_picks() && self.can_delete()
    }

    fn can_delete(&self) -> bool {
        !self.read_only() && self.editor.is_none() && self.subject().is_some_and(|(id, ..)| !self.change_pending(&id))
    }

    fn change_pending(&self, id: &str) -> bool {
        self.busy.iter().any(|(key, _)| key.split_once('/').is_some_and(|(bot, _)| bot == id))
    }

    fn open_editor(&mut self, editor: Sheet, focus: Option<FocusHandle>) {
        self.editor = Some(editor);
        self.edit_error = None;
        self.saving = false;
        self.problem = None;
        self.wants_focus = Some(focus.unwrap_or_else(|| self.sheet_focus.clone()));
    }

    pub fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.finish_editor(true, cx);
    }

    fn finish_editor(&mut self, restore_focus: bool, cx: &mut Context<Self>) {
        // An editor whose change is on its way stays until the response.
        if self.saving {
            return;
        }
        self.editor = None;
        self.edit_error = None;
        self.wants_focus = restore_focus.then(|| self.focus.clone());
        self.rebuild(cx);
    }

    fn profile_field(&self, field: ProfileField) -> &Entity<TextField> {
        match field {
            ProfileField::Name => &self.name,
            ProfileField::Job => &self.line,
            ProfileField::Instructions => &self.details,
        }
    }

    fn capture_profile(&mut self, cx: &mut App) {
        let Some(id) = &self.profile_shown else { return };
        let texts = ProfileField::ALL.map(|field| self.profile_field(field).read(cx).text().to_owned());
        let Some(draft) = self.profiles.get_mut(id) else { return };
        for ((key, field), text) in ProfileField::ALL.into_iter().zip(draft).zip(texts) {
            if text != field.text {
                field.text = text;
                field.generation += 1;
                let changed = field.pending.is_some() || field.held.is_some() || field.saved.as_ref() != Some(&field.text);
                key.keep(id, changed.then_some(field.text.as_str()), field.base.as_deref(), cx);
            }
        }
    }

    // When a bot moved again during a save, the peer that took the request
    // is the only computer whose list can report its refusal.
    fn read_profile_holds(&mut self, id: &str, cx: &mut Context<Self>) {
        let fields = self.profiles.entry(id.to_owned()).or_insert_with(|| ProfileField::ALL.map(|key| key.restore(id, cx)));
        let mut peers = HashMap::<String, Vec<_>>::new();
        for (key, field) in ProfileField::ALL.into_iter().zip(fields) {
            if let Some(hold) = &field.held && !hold.peer.is_empty() {
                peers.entry(hold.peer.clone()).or_default().push((key, hold.clone()));
            }
        }
        for (peer, holds) in peers {
            let Some(client) = self.client.peer(&peer) else { continue };
            let id = id.to_owned();
            self.run_on(client, format!("read-held/{id}/{peer}"), BoxClient::bots_said, move |this, answer, cx| {
                let Ok(list) = answer else { return };
                if list.held_unsaid { return }
                let waiting = list.held.iter().find(|h| h.bot == id);
                let refused = list.refused.iter().any(|r| r.bot == id);
                let Some(fields) = this.profiles.get_mut(&id) else { return };
                for (key, hold) in holds {
                    let field = &mut fields[key as usize];
                    let Some(current) = &mut field.held else { continue };
                    if *current != hold || field.pending.is_some() || field.queued.is_some() {
                        continue;
                    }
                    if let Some(held) = waiting {
                        current.status = PeerStatus::Waiting(Box::new(held.clone()));
                    } else if refused {
                        field.refused(key, &id, cx);
                    } else {
                        current.status = PeerStatus::Released;
                    }
                }
            }, cx);
        }
    }

    fn sync_profile(&mut self, cx: &mut Context<Self>) {
        self.capture_profile(cx);
        let Some((id, name, _)) = self.subject() else {
            self.profile_shown = None;
            return;
        };
        let values = if let Some(bot) = self.bot() {
            [Some(name), Some(bot.job.clone()), Some(bot.job_details.clone())]
        } else {
            let name = self.held(&id).and_then(|held| held.name()).unwrap_or(&name).to_owned();
            [Some(name), None, None]
        };
        let known = self.bots().is_some_and(|list| !list.held_unsaid);
        let confirmed = known && self.bot().is_some() && !self.read_only() && !self.unreached()
            && (self.owner().is_none() || (!self.overview.reading && !self.overview.failed));
        // What the box holds for the bot's computer, field by field; none while its list isn't
        // known, so nothing is concluded from a list that hasn't come.
        // A refusal the box lists for the bot: an edit it no longer holds was refused, not taken.
        let refused = !self.refused(&id).is_empty();
        let listed: Option<[Option<String>; 3]> = known.then(|| {
            let change = self.held(&id).and_then(|held| held.change.as_ref());
            ProfileField::ALL.map(|key| change.and_then(|change| change.get(key.key())?.as_str().map(str::to_owned)))
        });
        let draft = self.profiles.entry(id.clone()).or_insert_with(|| ProfileField::ALL.map(|key| key.restore(&id, cx)));
        for (ix, ((key, field), saved)) in ProfileField::ALL.into_iter().zip(draft).zip(values).enumerate() {
            // A restored draft from an older app may have no separate baseline.
            // Until the list arrives, neither Enter nor Escape can use an older
            // page value as that baseline.
            field.saved = if !known && field.error.is_some() && field.held.is_none() { None } else { saved };
            let idle = field.pending.is_none() && field.queued.is_none();
            match listed.as_ref().map(|listed| listed[ix].clone()) {
                Some(Some(holds)) if idle && field.held.as_ref().is_none_or(|hold| hold.peer.is_empty()) => {
                    // Words the box holds aren't unsaved, also when restored after a restart.
                    if field.text == holds && field.error.as_ref().is_some_and(|error| error.generation == field.generation) {
                        field.error = None;
                        field.clean_generation = field.generation;
                    }
                    field.held = Some(ProfileHold { peer: String::new(), text: holds, status: PeerStatus::Unknown });
                    if key.slot(&id).read(cx).is_some() {
                        key.keep_hold(&id, field.held.as_ref(), cx);
                    }
                }
                Some(None) if idle => if let Some(held) = field.held.clone() {
                    if refused && held.peer.is_empty() {
                        // Refused: the words stay, marked unsaved, so a blur doesn't send them
                        // again while Enter or Save can.
                        field.refused(key, &id, cx);
                    } else if confirmed && (held.peer.is_empty() || held.status == PeerStatus::Released)
                        && field.saved.as_deref() == Some(held.text.as_str())
                    {
                        // The bot's computer took it, and its copy here says so.
                        key.keep_hold(&id, None, cx);
                        field.held = None;
                        key.forget(&id, &held.text, cx);
                    }
                    // (Taken, but the bot as read here is older: it stays held until that catches up.)
                },
                _ => {}
            }
            // The window may have closed while the computer was accepting the edit.
            if confirmed && idle && field.held.is_none()
                && field.generation != field.clean_generation && field.saved.as_ref() == Some(&field.text)
            {
                key.forget(&id, &field.text, cx);
                field.clean_generation = field.generation;
                field.error = None;
                field.conflict = None;
            }
            // A refresh can change the baseline but only replaces a field without a draft.
            if idle && field.error.is_none() && field.generation == field.clean_generation {
                field.text = field.baseline().unwrap_or_default().to_owned();
                field.base = field.saved.clone();
            }
        }
        self.profile_shown = Some(id);
        self.draw_profile_fields(cx);
    }

    fn draw_profile_fields(&self, cx: &mut Context<Self>) {
        let Some(draft) = self.profile_shown.as_ref().and_then(|id| self.profiles.get(id)) else { return };
        for (field, state) in ProfileField::ALL.into_iter().zip(draft) {
            let read_only = self.read_only() || (field == ProfileField::Instructions && self.job_saving());
            let input = self.profile_field(field);
            if input.read(cx).text() != state.text {
                input.update(cx, |input, cx| {
                    if field == ProfileField::Instructions {
                        input.set_text_at_start(state.text.clone(), cx);
                    } else {
                        input.set_text(state.text.clone(), cx);
                    }
                });
            }
            if input.read(cx).is_read_only() != read_only {
                input.update(cx, |input, cx| input.set_read_only(read_only, cx));
            }
        }
    }

    fn profile_errors(&self) -> impl Iterator<Item = &str> {
        let fields = self.profile_shown.as_ref().and_then(|id| self.profiles.get(id));
        fields.into_iter().flat_map(|fields| ProfileField::INLINE.map(|key| &fields[key as usize]))
            .filter_map(|field| field.error.as_ref().map(|error| error.message.as_str()))
    }

    fn profile_key(&mut self, field: ProfileField, event: &TextFieldEvent, cx: &mut Context<Self>) {
        match event {
            TextFieldEvent::Changed => self.capture_profile(cx),
            TextFieldEvent::Submit(_) => self.queue_profile(&[field], true, cx),
            TextFieldEvent::Cancel => self.field_back(field, cx),
        }
    }

    /// Goes back to what's on its way, held or saved, and sends nothing. A read-only field, one
    /// under a sheet, or one whose baseline isn't known is left as it is.
    fn field_back(&mut self, field: ProfileField, cx: &mut Context<Self>) {
        if self.read_only() || self.sheet().is_some() {
            return;
        }
        self.capture_profile(cx);
        let Some(id) = self.profile_shown.clone() else { return };
        let Some(draft) = self.profiles.get_mut(&id).map(|draft| &mut draft[field as usize]) else { return };
        let Some(baseline) = draft.baseline().map(str::to_owned) else { return };
        draft.generation += 1;
        if let Some(pending) = &mut draft.pending {
            pending.generation = draft.generation;
        } else {
            draft.clean_generation = draft.generation;
        }
        draft.text = baseline;
        draft.queued = None;
        draft.error = None;
        draft.conflict = None;
        draft.base = draft.saved.clone();
        // Words on their way or held for the bot's computer keep their slot.
        let keep = draft.pending.is_some() || draft.held.is_some();
        field.keep(&id, keep.then_some(draft.text.as_str()), draft.base.as_deref(), cx);
        self.draw_profile_fields(cx);
        cx.notify();
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        self.queue_profile(&ProfileField::INLINE, true, cx);
        self.save_job(cx);
    }

    fn queue_profile(&mut self, fields: &[ProfileField], retry_failed: bool, cx: &mut Context<Self>) {
        if self.read_only() || self.sheet().is_some() {
            return;
        }
        self.capture_profile(cx);
        let Some(id) = self.profile_shown.clone() else { return };
        let owner = self.owner().map(|owner| owner.computer_key.clone());
        let Some(draft) = self.profiles.get_mut(&id) else { return };
        for &field in fields {
            let state = &mut draft[field as usize];
            if !retry_failed && state.error.as_ref().is_some_and(|error| error.generation == state.generation) {
                continue;
            }
            let text = state.text.trim();
            // Compare against what is already on its way, then what a box holds for the
            // bot's computer, then what is saved there.
            let Some(baseline) = state.baseline().map(str::to_owned) else { continue };
            if text == baseline {
                state.queued = None;
                if state.pending.is_none() {
                    // Held words keep their slot until the bot's computer has them.
                    if state.held.is_none() {
                        field.forget(&id, &state.text, cx);
                    }
                    state.text = baseline;
                    state.clean_generation = state.generation;
                    state.error = None;
                }
            } else if matches!(field, ProfileField::Name) && text.is_empty() {
                // Words on their way or held for the bot's computer keep their slot.
                let keep = state.pending.is_some() || state.held.is_some();
                field.slot(&id).keep(keep.then(|| Written { words: baseline.clone(), ..Default::default() }), cx);
                state.text = baseline.to_owned();
                state.generation += 1;
                state.queued = None;
                state.error = Some(FieldError { generation: state.generation, message: bot_words::NEEDS_NAME.into() });
            } else {
                state.queued = Some(FieldSave {
                    text: text.to_owned(), generation: state.generation, owner: owner.clone(),
                });
            }
        }
        self.drain_profile(&id, cx);
        self.draw_profile_fields(cx);
        cx.notify();
    }

    // A change waiting behind another field belongs to the computer it was
    // edited on. Stop automatic delivery on disconnect, but leave the draft
    // and its generation intact for an explicit retry after reconnecting.
    fn keep_unsent_drafts(&mut self) {
        if matches!(self.said, Reading::NotYet) {
            return;
        }
        let asleep = self.sandbox_bots.clone();
        for (id, fields) in &mut self.profiles {
            for (field, state) in ProfileField::ALL.into_iter().zip(fields) {
                let Some(owner) = state.queued.as_ref().and_then(|save| save.owner.as_ref()) else { continue };
                // (One that sleeps is woken for it.)
                if matches!(&self.said, Reading::Ready(list) if list.elsewhere.iter().any(|bot|
                    &bot.id == id && &bot.computer_key == owner && !bot.unlisted && (!bot.away || asleep.contains_key(id)) && !bot.updating))
                {
                    continue;
                }
                state.queued = None;
                state.error = Some(field.unsaved(state.generation));
            }
        }
    }

    fn drain_profile(&mut self, id: &str, cx: &mut Context<Self>) {
        self.keep_unsent_drafts();
        if self.change_pending(id) || matches!(self.said, Reading::NotYet)
            || (self.profile_shown.as_deref() == Some(id) && self.read_only())
        {
            return;
        }
        let Some(draft) = self.profiles.get_mut(id) else { return };
        // Save one field at a time so a refusal leaves other fields free to save.
        let Some((field, state, save)) = ProfileField::ALL.into_iter().zip(draft).find_map(|(field, state)| {
            let save = state.queued.take()?;
            if state.held.is_none() && state.saved.as_deref() == Some(&save.text) {
                if state.generation == save.generation {
                    field.forget(id, &state.text, cx);
                    state.clean_generation = state.generation;
                }
                return None;
            }
            Some((field, state, save))
        }) else { return };
        let (text, base) = (save.text.clone(), state.base.clone());
        state.error = None;
        state.pending = Some(save);
        let id = id.to_owned();
        let key = format!("{id}/profile");
        self.set_busy(&key, "Saving…");
        let target = id.clone();
        // (A job's text is compared with what it is there now, so it goes there. The rest can wait
        // here for a computer that sleeps.)
        let waits = field != ProfileField::Instructions && self.sleeps(&id);
        let (client, peer) = match self.listed_there(&id).filter(|_| !waits) {
            Some(owner) => (self.client.peer_for_owner(&owner.computer_key, &owner.computer), owner.computer_key.clone()),
            None => (self.client.clone(), String::new()),
        };
        let send = move |client: &BoxClient| match field {
            ProfileField::Name => client.change_bot(&target, &BotChange { name: Some(text), ..BotChange::default() }).map(JobSaved::Done),
            ProfileField::Job => client.change_bot(&target, &BotChange { job_line: Some(text), ..BotChange::default() }).map(JobSaved::Done),
            ProfileField::Instructions => client.change_job(&target, &text, base.as_deref()),
        };
        self.run_there(&id.clone(), client, key.clone(), send, Err, move |this, came, cx| {
            this.done(&key);
            this.capture_profile(cx);
            let outcome = match came {
                Ok(JobSaved::Done(outcome)) => Ok(outcome),
                Ok(JobSaved::Changed(changed)) => return this.job_conflicts(&id, changed, cx),
                Err(error) => Err(error),
            };
            if let Some(state) = this.profiles.get_mut(&id).map(|draft| &mut draft[field as usize])
                && let Some(sent) = state.pending.take()
            {
                match &outcome {
                    // The change is held for the bot's computer, not saved there yet. Keep the
                    // local draft, so a later refusal doesn't lose the user's words; it is not
                    // sent again by itself.
                    Ok(Outcome::Held(held)) => {
                        let holds = held.change.as_ref()
                            .and_then(|change| change.get(field.key())?.as_str().map(str::to_owned))
                            .unwrap_or(sent.text);
                        if state.generation == sent.generation {
                            // The field shows, and its slot keeps, exactly what's held.
                            field.slot(&id).keep(Some(Written { words: holds.clone(), ..Default::default() }), cx);
                            state.text = holds.clone();
                            state.clean_generation = state.generation;
                        }
                        let status = if peer.is_empty() { PeerStatus::Unknown } else { PeerStatus::Waiting(held.clone()) };
                        state.held = Some(ProfileHold { peer: peer.clone(), text: holds, status });
                        field.keep_hold(&id, state.held.as_ref(), cx);
                    }
                    Ok(answer) => {
                        let saved = match answer {
                            Outcome::Done(Some(bot)) => match field {
                                ProfileField::Name => bot.name.clone(),
                                ProfileField::Job => bot.job.clone(),
                                ProfileField::Instructions => bot.job_details.clone(),
                            },
                            _ => sent.text,
                        };
                        field.keep_hold(&id, None, cx);
                        state.held = None;
                        if state.generation == sent.generation {
                            field.forget(&id, &state.text, cx);
                            state.text = saved.clone();
                            state.clean_generation = state.generation;
                        }
                        state.base = Some(saved.clone());
                        state.saved = Some(saved);
                    }
                    Err(error) if state.error.is_none() => {
                        state.error = Some(FieldError {
                            generation: sent.generation,
                            message: match field {
                                ProfileField::Instructions => edit_problem(error, "Couldn’t save the job.", "What you wrote is still here. Try again."),
                                _ => edit_problem(error, "Couldn’t save the change.", "Check the fields and try again."),
                            },
                        });
                    }
                    // A newer draft already has its own retry notice.
                    Err(_) => {}
                }
            }
            if this.profile_shown.as_deref() == Some(&id) {
                this.draw_profile_fields(cx);
                if field == ProfileField::Instructions && this.overview.job.editing && outcome.is_ok() && !this.job_changed() {
                    this.end_job(cx);
                }
            }
            match outcome {
                // A peer's hold does not belong to the local computer's list.
                Ok(Outcome::Held(_)) if !peer.is_empty() => cx.emit(BotsEvent::Changed),
                Ok(answer) => this.took(&id, answer, false, cx),
                Err(_) => {}
            }
        }, cx);
    }

    /// Return or Escape in an inline field.
    fn editor_key(&mut self, event: &TextFieldEvent, cx: &mut Context<Self>) {
        match event {
            TextFieldEvent::Submit(_) => self.save_editor(cx),
            TextFieldEvent::Cancel => self.close_editor(cx),
            TextFieldEvent::Changed => {}
        }
    }

    /// Picks a colour, a shape or a material in the look's sheet.
    pub fn pick_look(&mut self, part: LookPart<'_>, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if let Some(Sheet::Look { look, .. }) = &mut self.editor {
            part.put(look);
            cx.notify();
        }
    }

    /// Send Save or Delete and keep the editor open until the request completes.
    pub fn save_editor(&mut self, cx: &mut Context<Self>) {
        if self.sheet().is_some() {
            self.submit_editor(true, cx);
        } else {
            self.save_profile(cx);
        }
    }

    fn submit_editor(&mut self, restore_focus: bool, cx: &mut Context<Self>) {
        if self.saving || self.read_only() {
            return;
        }
        let Some(editor) = self.editor.clone() else { return };
        if let Sheet::Personality(personality) = &editor {
            self.save_personality(personality.clone(), cx);
            return;
        }
        let change = match &editor {
            Sheet::Look { look } => Some(BotChange { look: Some(look.clone()), ..BotChange::default() }),
            Sheet::Delete => None,
            Sheet::Personality(_) => unreachable!("saved separately"),
        };
        let Some((bot, _, _)) = self.subject() else { return };
        self.saving = true;
        self.edit_error = None;
        self.disable_editor_fields(&editor, true, cx);
        let key = format!("{bot}/editor");
        self.set_busy(&key, "Saving…");
        let (id, deleting, page) = (bot.clone(), change.is_none(), self.shown.clone());
        // An unfinished bot has no page on the owner. Its deletion still uses the local route.
        let client = if self.owner().is_some_and(|bot| bot.unfinished) { self.client.clone() } else { self.change_client() };
        self.run_on(client,
            key.clone(),
            move |client| match &change {
                Some(change) => client.change_bot(&id, change),
                None => client.delete_bot(&id),
            },
            move |this, outcome, cx| {
                this.done(&key);
                let its_editor = this.shown == page && this.editor.as_ref() == Some(&editor);
                if its_editor {
                    this.saving = false;
                    this.disable_editor_fields(&editor, false, cx);
                }
                match outcome {
                    Ok(outcome) => {
                        if its_editor {
                            this.editor = None;
                            this.wants_focus = restore_focus.then(|| this.focus.clone());
                        }
                        this.took(&bot, outcome, deleting, cx);
                    }
                    Err(error) if its_editor => {
                        let retry = match editor {
                            Sheet::Look { .. } => "Choose an avatar and try again.",
                            _ => "Try again.",
                        };
                        this.edit_error = Some(edit_problem(&error, if deleting { "Couldn’t delete the bot." } else { "Couldn’t save the change." }, retry));
                    }
                    // You've gone elsewhere meanwhile: nothing changed, and nothing is said over
                    // another bot's page.
                    Err(_) => {}
                }
            },
            cx,
        );
        self.rebuild(cx);
    }

    fn save_personality(&mut self, personality: Personality, cx: &mut Context<Self>) {
        let Some(bot) = self.bot().map(|bot| bot.id.clone()) else { return };
        let name = self.personality_name.read(cx).text().trim().to_owned();
        let description = self.personality_description.read(cx).text().trim().to_owned();
        let editor = Sheet::Personality(personality.clone());
        let page = self.shown.clone();
        let key = format!("{bot}/editor");
        self.saving = true;
        self.edit_error = None;
        self.disable_editor_fields(&editor, true, cx);
        self.set_busy(&key, "Saving…");
        self.run_there(&bot, self.owner_client(),
            key.clone(),
            move |client| client.change_personality(&personality.id, &name, &description),
            Err,
            move |this, result, cx| {
                this.done(&key);
                let active = this.shown == page && this.editor.as_ref() == Some(&editor);
                if active {
                    this.saving = false;
                    this.disable_editor_fields(&editor, false, cx);
                }
                match result {
                    Ok(changed) => {
                        if active {
                            this.close_editor(cx);
                        }
                        if let Reading::Ready(templates) = &mut this.templates {
                            if let Some(choice) = templates.personalities.iter_mut().find(|choice| choice.id == changed.id) {
                                *choice = changed;
                            }
                        }
                        // Refresh any catalogue read begun while the change was pending.
                        this.read_offers(cx);
                    }
                    Err(error) if active => {
                        this.edit_error = Some(edit_problem(&error, "Couldn’t save the personality.", "Check the name and description, then try again."));
                    }
                    Err(_) => {}
                }
            },
            cx,
        );
        self.rebuild(cx);
    }

    fn disable_editor_fields(&self, editor: &Sheet, disabled: bool, cx: &mut Context<Self>) {
        let fields = match editor {
            Sheet::Personality(_) => &[&self.personality_name, &self.personality_description][..],
            _ => return,
        };
        for field in fields {
            field.update(cx, |field, cx| field.set_disabled(disabled, cx));
        }
    }

    /// A row's own change (a menu's pick): busy while it goes, then the box's answer, or its
    /// refusal over the page.
    fn change(&mut self, key: &str, change: BotChange, cx: &mut Context<Self>) {
        let Some(bot) = self.bot().map(|bot| bot.id.clone()) else { return };
        self.problem = None;
        // (Busy and its answer are this bot's row's, whatever shows by then.)
        let (key, id) = (format!("{bot}/{key}"), bot.clone());
        self.set_busy(&key, "Saving…");
        self.run_on(self.change_client(),
            key.clone(),
            move |client| client.change_bot(&id, &change),
            move |this, outcome, cx| {
                this.done(&key);
                match outcome {
                    Ok(outcome) => this.took(&bot, outcome, false, cx),
                    Err(error) if this.bot().is_some_and(|b| b.id==bot) => {
                        this.problem = Some(edit_problem(&error, "Couldn’t save the change.", "Choose an option and try again."));
                    }
                    Err(_) => {}
                }
            },
            cx,
        );
    }

    /// What the box answered a change or a delete with, drawn: the bot as it is now, or what it
    /// holds for the computer the bot lives on.
    fn took(&mut self, bot: &str, outcome: Outcome, deleted: bool, cx: &mut Context<Self>) {
        let at = self.now();
        let sleeps = self.sleeps(bot);
        // It counts at once where its computer sleeps: the page shows it as it will be there.
        if let (true, Some(key), Outcome::Held(held)) = (sleeps, self.page_key(), &outcome)
            && key.1 == bot
            && let Some((page, _)) = self.overview.cache.get_mut(&key)
        {
            held.show_on(&mut page.bot);
        }
        if let (Some(key), Outcome::Done(Some(now))) = (self.page_key(), &outcome)
            && key.1 == bot
            && let Some((page, _)) = self.overview.cache.get_mut(&key)
        {
            if page.bot.job_details != now.job_details {
                page.job_changed = Some(at);
            }
            page.bot = (**now).clone();
        }
        if let Reading::Ready(said) = &mut self.said {
            match outcome {
                Outcome::Done(Some(mut now)) => {
                    if let Some(listed) = said.bots.iter_mut().find(|each| each.id == bot) {
                        // (A change answers without what it's doing: that stays as last said.)
                        if now.now == Default::default() {
                            now.now = listed.now.clone();
                            now.line = listed.line.clone();
                            now.mark = listed.mark.clone();
                        }
                        *listed = *now;
                    }
                }
                Outcome::Done(None) if deleted => {
                    said.bots.retain(|each| each.id != bot);
                    // (Its page never stays on it: another bot is picked, or none is left.)
                    let key = match &self.shown {
                        Shown::Bot(id) if id == bot => Some(format!("bot:{bot}")),
                        Shown::Elsewhere(id) if id == bot => Some(format!("elsewhere:{bot}")),
                        _ => None,
                    };
                    if let Some(key) = key {
                        cx.emit(BotsEvent::Deleted(key));
                    }
                }
                Outcome::Done(None) => {}
                Outcome::Held(held) => {
                    said.held.retain(|each| each.bot != bot);
                    // (Its page never stays on one that's deleted.)
                    if sleeps && held.delete && matches!(&self.shown, Shown::Elsewhere(id) if id == bot) {
                        cx.emit(BotsEvent::Deleted(format!("elsewhere:{bot}")));
                    }
                    said.held.push(*held);
                }
            }
        }
        // The sidebar's list, and whatever else changed with it, as the box says it now.
        cx.emit(BotsEvent::Changed);
    }
}

/// How a personality left to the model is named (on a bot's page and on New Bot).
pub(crate) const OWN_WAY: &str = "Default tone";
pub(crate) const OWN_WAY_DESCRIPTION: &str = "Uses the model’s default style.";

fn delete_row(bot: &str) -> Row {
    Row { key: "bot-delete".into(), title: format!("Delete {bot}…"), detail: String::new(), control: Control::Delete }
}

fn edit_problem(error: &kuvo_box::Error, problem: &str, retry: &str) -> String {
    match error {
        // Its message says what's wrong and what to do.
        // COMPAT(2027-03-11): a box from before that `reason` is known by its messages. Goes with the app's other old-box fallbacks.
        kuvo_box::Error::Refused(refusal) if refusal.reason.as_deref() == Some(bot_words::EXPLAINED) || bot_words::explains(&refusal.message) => refusal.message.clone(),
        error if kuvo_box::boxes::wake_failed(error) => format!("{problem} {error} Try again."),
        kuvo_box::Error::NeedsUpdating { .. } => format!("{problem} Its computer needs a newer version of Kuvo. It updates by itself: try again once it has."),
        kuvo_box::Error::NotRunning(_) | kuvo_box::Error::Unreachable(_) => {
            format!("{problem} Check that the computer is online, then try again.")
        }
        _ => format!("{problem} {retry}"),
    }
}

/// "name", "name and look", "name, look and job".
fn listed<S: AsRef<str>>(words: &[S]) -> String {
    match words {
        [] => String::new(),
        [one] => one.as_ref().to_owned(),
        [most @ .., last] => format!("{} and {}", most.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(", "), last.as_ref()),
    }
}

/// A bot that lives on another of your computers, as it's drawn: all of it the box's
/// (`elsewhere` in `kuvo/bots`), named where the box had no name for it.
#[derive(Clone, Debug, PartialEq)]
pub struct There {
    pub id: String,
    pub name: String,
    pub look: Option<Look>,
    /// What it does, in a few words, as its computer last said (empty: none said).
    pub job: String,
    /// The computer it lives on, by the name the box gave it.
    pub computer: String,
    /// One of your computers lists it now, so it can be changed from here.
    pub listed: bool,
    /// The box holds a change or a delete for it.
    pub waiting: bool,
    /// Its computer refused a change, lately.
    pub refused: bool,
    /// Its making never finished there: there only to be deleted.
    pub unfinished: bool,
}

impl There {
    pub fn of(bot: &Elsewhere) -> There {
        let computer = computer_name(&bot.computer).to_owned();
        There {
            id: bot.id.clone(),
            // (One the box has no name for: PROTOCOL.md, `bots.elsewhere`.)
            name: bot.name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| format!("A bot on {computer}")),
            look: bot.look.clone(),
            job: bot.job.clone(),
            computer,
            listed: !bot.unlisted,
            waiting: bot.waiting,
            refused: bot.refused,
            unfinished: bot.unfinished,
        }
    }
}

/// A computer by the name the box gave it; where it gave none, a neutral one.
pub fn computer_name(name: &str) -> &str {
    if name.trim().is_empty() { "another computer" } else { name }
}

pub(crate) fn capitalized(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// This New Bot's own id (8 to 64 of `A-Za-z0-9_-`), sent again with a retry.
fn new_request() -> String {
    BoxClient::new_id().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).take(64).collect()
}

/// How one of a bot's sessions stands, in a word or two, from the box's state (none for a state a
/// newer box names: nothing is claimed of it).
pub fn state_words(state: WorkState) -> Option<&'static str> {
    Some(match state {
        WorkState::Working => Dot::AtWork.words(),
        WorkState::Asking => Dot::NeedsYou.words(),
        WorkState::Finished => "Finished",
        WorkState::Failed => "Failed",
        WorkState::Stopped => "Stopped",
        WorkState::Idle => "Idle",
        WorkState::Other => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whats_held_is_listed_in_words() {
        assert_eq!(listed::<&str>(&[]), "");
        assert_eq!(listed(&["name"]), "name");
        assert_eq!(listed(&["name", "look"]), "name and look");
        assert_eq!(listed(&["name", "look", "job"]), "name, look and job");
        let request = new_request();
        assert!((8..=64).contains(&request.len()) && request.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{request}");
    }

    /// A refusal that says what to do is shown as the box says it; any other, what went wrong here.
    #[test]
    fn a_refusal_that_explains_itself_is_shown_in_the_boxs_words() {
        let shown = |body: serde_json::Value| {
            let refusal = kuvo_box::Refusal::from_answer(400, body.to_string().as_bytes());
            edit_problem(&kuvo_box::Error::Refused(refusal), "Couldn’t save the job.", "Try again.")
        };
        assert_eq!(shown(serde_json::json!({ "message": "Shorten it to 300 characters.", "reason": "explained" })), "Shorten it to 300 characters.");
        assert_eq!(shown(serde_json::json!({ "message": "That isn’t a model." })), "Couldn’t save the job. Try again.");
        // COMPAT(2027-03-11): an older box's, known by its message.
        assert_eq!(shown(serde_json::json!({ "message": bot_words::MOVING })), bot_words::MOVING);
    }
}
