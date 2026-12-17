//! Conversation activity: a column of its own right of the chat, opened and closed only by its
//! header button, holding one floating card of the sections chosen (Customize, kept by this
//! computer's box). The chat narrows to make room for it, and it stays open while you read,
//! scroll, type and click in the chat. The activity feeds stay live while it's closed.
use kuvo_ui::{Raised as _, popover::ROW_SIDE};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle,
    Focusable, InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, WeakEntity,
    Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::areas::Look;
use kuvo_box::artifacts::{Artifact, Outputs, Version};
use kuvo_box::background::{Activity, ActivitySession, Background};
use kuvo_box::bots::{WorkSession, WorkState};
use kuvo_box::display_words::CountPiece;
use kuvo_box::follow::Followed;
use kuvo_box::session_context::{ContextSize, SessionContext, Summarize, short_tokens};
use kuvo_box::{BoxClient, Follow, Where};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextRow, TypeSize,
    icon::{Mark, provider_mark, provider_mark_color},
    menu::Tooltip,
    small::status_dot,
    text_field::{TextField, TextFieldEvent},
    theme::{radius, space},
};

use crate::activity_sections::{Section, Sections};
use crate::wakes::{self, WakeSchedule};

mod captions;
mod card;
mod outputs;

pub use card::ActivityCard;
pub(crate) use card::context_near;
pub use outputs::output_kind;

use captions::strip_captions;
use outputs::{
    append_outputs, ext_tag, output_icon, read_preview, read_thumbnail, refresh_outputs,
    telling_folders, Preview,
};

/// Opens a session's conversation (the workspace's, handed in).
pub type Opener = Rc<dyn Fn(&str, Option<&str>, &mut Window, &mut App)>;
/// Opens a group chat by its id (the workspace's, handed in).
pub type GroupOpener = Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// Opens what the side panel shows for this conversation: a process's output, its subagents, a side
/// chat (the workspace's, handed in).
pub type PanelOpener = Rc<dyn Fn(crate::panel::Arrival, &mut Window, &mut App)>;
/// Opens the Activity column right of the chat, or closes it (the workspace's, handed in).
pub type ActivityToggle = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type BotLook = Rc<dyn Fn(&str, &App) -> Option<(String, Look)>>;

pub struct WorkBars {
    client: BoxClient,
    session: String,
    live: bool,
    /// The bot this conversation is, whose sessions show in a bar of their own.
    bot: Option<String>,
    /// Activity's one feed, as its box last said it (#5196): drawn as sent.
    background: Background,
    stopping_all: bool,
    /// What its box said of it at least once (or couldn't): the popover draws once it has.
    background_heard: bool,
    /// Its box turned the feed down since it last said it: what it said stays, but no dot says
    /// it's at work now.
    background_failed: bool,
    /// Its feed's sessions at work (its subagents are counted apart, from the box's list of them),
    /// and its bot's that ended, as rows.
    active_rows: Rc<[SessionRow]>,
    recent_rows: Rc<[SessionRow]>,
    /// The client of this computer's box, which keeps the card's sections.
    nearest: BoxClient,
    /// Its Activity column is on screen.
    shown: bool,
    /// Its conversation's view: the pictures it shows, read only while its Activity column is
    /// there, and opened among them all.
    conversation: Option<WeakEntity<crate::conversation::ConversationView>>,
    toggle: Option<ActivityToggle>,
    trigger_focus: FocusHandle,
    /// Its wake chip, as the box words it.
    wake_label: Option<String>,
    wake_computer: String,
    now: Option<f64>,
    stopping: HashSet<String>,
    failure: Option<String>,
    /// The latest read of each, so an older one coming back late is left.
    background_reads: u64,
    opener: Option<Opener>,
    group_opener: Option<GroupOpener>,
    panel: Option<PanelOpener>,
    bot_look: Option<BotLook>,
    _background_follow: Option<Follow<Followed<Background>>>,
    /// Where the conversation lives on its box, once known (its context is read there).
    place: Option<Where>,
    /// How full its context is, as its box last said (none: it doesn't say, or not yet measured).
    context: Option<ContextSize>,
    /// The owner that supplied the control receives this conversation's edits.
    summarize: Option<(BoxClient, Summarize)>,
    summary_edit: Option<(Entity<TextField>, Subscription)>,
    saving_summary: bool,
    drag_summary: Option<u64>,
    summarize_failure: Option<String>,
    /// Its context was read (or couldn't be): the popover draws once it has.
    context_heard: bool,
    context_reads: u64,
    /// The conversation as last told (running, how many messages): its context is read again as
    /// a step or a turn ends.
    told: Option<(bool, usize)>,
    tasks: Vec<Task<()>>,
}

/// What the card folds, as the user left it: a section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fold {
    Section(Section),
}

/// Each conversation's folds, by its session's id: only a click changes them, never sessions
/// starting and ending or a list read again, and they outlast its view being made again.
#[derive(Default)]
struct Folds(HashMap<String, HashSet<Fold>>);

impl gpui::Global for Folds {}

/// Every fold forgotten, as a fresh app has them (shots, one screen after another).
#[cfg(feature = "stand-in")]
pub fn forget_folds(cx: &mut App) {
    cx.set_global(Folds::default());
}

/// How near the summarize point (of it) the strip turns to a warning.
const NEAR_SUMMARY: f64 = 0.9;

impl WorkBars {
    /// Activity in `session`'s conversation. `live`: follow its box (the app); else it shows what
    /// it's read with [`WorkBars::read_at_once`] (tests and shots).
    /// `nearest`: this computer's box, which keeps the card's sections.
    pub fn new(client: BoxClient, nearest: BoxClient, session: String, live: bool, cx: &mut Context<Self>) -> WorkBars {
        let mut bars = WorkBars {
            client: client.clone(),
            session,
            live,
            bot: None,
            background: Background::default(),
            stopping_all: false,
            background_heard: false,
            background_failed: false,
            active_rows: Rc::from([]),
            recent_rows: Rc::from([]),
            nearest,
            shown: false,
            conversation: None,
            toggle: None,
            trigger_focus: cx.focus_handle(),
            wake_label: None,
            wake_computer: String::new(),
            now: None,
            stopping: HashSet::new(),
            failure: None,
            background_reads: 0,
            opener: None,
            group_opener: None,
            panel: None,
            bot_look: None,
            _background_follow: None,
            place: None,
            context: None,
            summarize: None,
            summary_edit: None,
            saving_summary: false,
            drag_summary: None,
            summarize_failure: None,
            context_heard: false,
            context_reads: 0,
            told: None,
            tasks: Vec::new(),
        };
        if live {
            // What runs for it, now and as the box says it changes (one past the counts' limit too).
            let follow = client.follow_session_background(&bars.session);
            let updates = follow.updates().clone();
            bars._background_follow = Some(follow);
            bars.tasks.push(cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if this.update(cx, |this, cx| this.take_background_update(update, cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        bars
    }

    fn spawn<T: Send + 'static>(&mut self, cx: &mut Context<Self>, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut WorkBars, T, &mut Context<Self>) + 'static) {
        let task = cx.background_executor().spawn(async move { work() });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| then(this, result, cx)).ok();
        }));
    }

    /// How a row opens its conversation.
    pub fn set_panel_opener(&mut self, opener: PanelOpener) {
        self.panel = Some(opener);
    }

    /// Its conversation's view, whose pictures its Activity lists.
    pub(crate) fn set_conversation(&mut self, view: WeakEntity<crate::conversation::ConversationView>) {
        self.conversation = Some(view);
    }

    /// How its button opens and closes the Activity column.
    pub fn set_activity_toggle(&mut self, toggle: ActivityToggle) {
        self.toggle = Some(toggle);
    }

    /// Its Activity column is on screen, or not (the window says, as its column shows).
    pub(crate) fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            self.drag_summary = None;
            let context = shown && crate::activity_sections::shown(Section::Context, cx);
            if context {
                self.read_context(cx);
            }
            cx.notify();
        }
    }


    pub fn session(&self) -> &str {
        &self.session
    }

    pub fn set_opener(&mut self, opener: Opener) {
        self.opener = Some(opener);
    }

    pub fn set_group_opener(&mut self, opener: GroupOpener) {
        self.group_opener = Some(opener);
    }

    /// Opens group chat `group` (from a bot's answer posted there).
    pub fn open_group(&self, group: &str, window: &mut Window, cx: &mut App) {
        if let Some(opener) = self.group_opener.clone() {
            let group = group.to_owned();
            window.defer(cx, move |window, cx| opener(&group, window, cx));
        }
    }

    pub(crate) fn set_bot_look(&mut self, lookup: BotLook) {
        self.bot_look = Some(lookup);
    }

    pub(crate) fn set_wakes(&mut self, label: Option<String>, computer: String, cx: &mut Context<Self>) {
        if self.wake_label != label || self.wake_computer != computer {
            self.wake_label = label;
            self.wake_computer = computer;
            cx.notify();
        }
    }

    /// The clock its rows count from (tests and shots); the app's own otherwise.
    pub(crate) fn set_now(&mut self, now: f64) {
        self.now = Some(now);
    }

    fn wake_label(&self) -> Option<String> {
        self.wake_label.clone()
    }

    fn wake_source(&self) -> wakes::Source {
        wakes::Source { client: self.client.clone(), session: self.session.clone(), computer: self.wake_computer.clone(), live: self.live }
    }

    /// The bot this conversation is (none: not a bot's). Its box says what's at work of the bot's
    /// on the conversation's own feed.
    pub fn set_bot(&mut self, bot: Option<String>, cx: &mut Context<Self>) {
        if self.bot == bot {
            return;
        }
        self.bot = bot;
        self.rebuild_sessions();
        cx.notify();
    }

    /// What it asks changed (a subagent waiting on you, or not): what runs is read again.
    pub fn asks_changed(&mut self, cx: &mut Context<Self>) {
        if self.live && self.activity().is_some_and(|activity| !activity.sessions.is_empty()) {
            self.read_background(cx);
        }
    }

    /// Reads what runs for it once, where it isn't followed: a followed list is its box's, kept
    /// by it (a command listed a second after it ended), and a single read would undo that.
    fn read_background(&mut self, cx: &mut Context<Self>) {
        if self._background_follow.is_some() {
            return;
        }
        self.background_reads += 1;
        let read = self.background_reads;
        let (client, session) = (self.client.clone(), self.session.clone());
        self.spawn(cx, move || client.session_background(&session), move |this, background, cx| {
            if this.background_reads == read
                && let Ok(background) = background
            {
                this.take_background(background, cx);
            }
        });
    }

    fn take_background_update(&mut self, update: Followed<Background>, cx: &mut Context<Self>) {
        match update {
            Followed::Now(background) => self.take_background(background, cx),
            // (What it said last stays: the line tries again by itself.)
            Followed::Failed(_) => {
                self.background_heard = true;
                self.background_failed = true;
                self.background_reads += 1;
                cx.notify();
            }
        }
    }

    /// What runs for it besides its turn, as its box said: drawn as it's said.
    pub fn take_background(&mut self, background: Background, cx: &mut Context<Self>) {
        self.background_heard = true;
        self.background_failed = false;
        if self.background != background {
            self.background = background;
            self.rebuild_sessions();
        }
        cx.notify();
    }

    /// What its box says now, read at once on this thread (tests and shots).
    #[cfg(feature = "stand-in")]
    pub fn read_at_once(&mut self, cx: &mut Context<Self>) {
        let background = self.client.session_background(&self.session);
        self.take_background_update(match background {
            Ok(value) => Followed::Now(value),
            Err(error) => Followed::Failed(error),
        }, cx);
    }

    pub fn background(&self) -> &Background {
        &self.background
    }

    /// Its box has said what runs for it, or that it couldn't: before then the popover shows it
    /// loading rather than drawing part of it.
    fn heard(&self) -> bool {
        !self.live || self.background_heard
    }

    /// Whether `fold` is folded (a section) or open (all sessions), as the user left it.
    fn is_folded(&self, fold: Fold, cx: &App) -> bool {
        cx.try_global::<Folds>().is_some_and(|folds| folds.0.get(&self.session).is_some_and(|set| set.contains(&fold)))
    }

    /// Folds `fold`, or opens it again: the user's click, the only thing that changes it.
    fn fold(&mut self, fold: Fold, cx: &mut Context<Self>) {
        let set = cx.default_global::<Folds>().0.entry(self.session.clone()).or_default();
        if !set.remove(&fold) {
            set.insert(fold);
        }
        cx.notify();
    }

    /// What's at work under it (its bot's too), as its box lists it.
    fn activity(&self) -> Option<&Activity> {
        self.background.activity.as_ref()
    }

    /// The questions waiting on this conversation now, as its box names them (not its subagents'):
    /// each asking session, and the message here that tells of its question.
    pub fn waiting_questions(&self) -> HashMap<String, String> {
        self.activity()
            .into_iter()
            .flat_map(|activity| &activity.sessions)
            .filter(|row| row.state == WorkState::Asking && !row.subagent)
            .filter_map(|row| Some((row.session.clone(), row.asking.clone()?)))
            .collect()
    }

    /// Something is at work for it besides its own turn, as its box says (#5606): a command it
    /// left running, or a subagent at work. Never a bot's other sessions: they show on their rows.
    fn is_running(&self) -> bool {
        if self.background_failed {
            return false;
        }
        self.background.at_work
    }

    /// Its rows, as its feed lists them: the sessions at work (not its subagents: they're counted
    /// apart), and its bot's that ended.
    fn rebuild_sessions(&mut self) {
        let active: Vec<SessionRow> = self.activity().into_iter().flat_map(|activity| &activity.sessions)
            .filter(|row| !row.subagent).map(SessionRow::from_activity).collect();
        let recent: Vec<SessionRow> = self.background.finished.iter().map(SessionRow::from_work).collect();
        self.active_rows = active.into();
        self.recent_rows = recent.into();
    }

    /// Opens `session`'s conversation (on its computer), once what's under way here has ended
    /// (a row's click holds this conversation's Activity, which opening another one tells it's
    /// no longer shown).
    pub fn open(&self, session: &str, computer: Option<&str>, window: &mut Window, cx: &mut App) {
        if let Some(opener) = self.opener.clone() {
            let (session, computer) = (session.to_owned(), computer.map(str::to_owned));
            window.defer(cx, move |window, cx| opener(&session, computer.as_deref(), window, cx));
        }
    }

    /// Stops a command it left running: its agent hears that it ended, with what it printed.
    pub fn stop_command(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(command) = self.background.commands.iter().find(|command| command.id == id).cloned() else { return };
        self.stopping.insert(id.to_owned());
        self.failure = None;
        cx.notify();
        let client = self.client.clone();
        let id = id.to_owned();
        self.spawn(cx, move || client.stop_command(&command), move |this, result, cx| {
            this.stopping.remove(&id);
            if let Err(error) = result {
                this.failure = Some(format!("It didn’t stop: {}", kuvo_box::accounts::said(&error)));
            }
            this.after_stop(cx);
        });
    }

    /// Stops a session at work (a subagent, or one of the bot's): what waits for it is held.
    pub fn stop_session(&mut self, session: &str, cx: &mut Context<Self>) {
        self.stopping.insert(session.to_owned());
        self.failure = None;
        cx.notify();
        let (client, id) = (self.client.clone(), session.to_owned());
        let stopped = id.clone();
        self.spawn(cx, move || client.stop_session(&id, None, &[]), move |this, result, cx| {
            this.stopping.remove(&stopped);
            if let Err(error) = result {
                this.failure = Some(format!("It didn’t stop: {}", kuvo_box::accounts::said(&error)));
            }
            this.after_stop(cx);
        });
    }

    fn stop_all(&mut self, cx: &mut Context<Self>) {
        let Some(bot) = self.bot.clone() else { return };
        self.stopping_all = true;
        self.failure = None;
        let client = self.client.clone();
        self.spawn(cx, move || client.stop_bot_work(&bot), |this, result, cx| {
            this.stopping_all = false;
            if let Err(error) = result {
                this.failure = Some(format!("The sessions didn’t stop: {}", kuvo_box::accounts::said(&error)));
            }
            this.after_stop(cx);
        });
        cx.notify();
    }

    /// The conversation as its view last read it: where it lives, whether it runs and how many
    /// messages it has. While its Activity shows, its context is read again as a step or turn ends.
    pub fn conversation_changed(&mut self, place: Where, running: bool, messages: usize, cx: &mut Context<Self>) {
        self.place = Some(place);
        let told = Some((running, messages));
        if self.told != told {
            self.told = told;
            if self.shown && crate::activity_sections::shown(Section::Context, cx) {
                self.read_context(cx);
            }
        }
    }

    /// Reads how full its context is now, as its box says (where it fails, the last known stays).
    fn read_context(&mut self, cx: &mut Context<Self>) {
        self.context_reads += 1;
        let read = self.context_reads;
        let (client, session, place) = (self.client.clone(), self.session.clone(), self.place);
        let work = move || -> kuvo_box::Result<(BoxClient, SessionContext)> {
            let (owner, place) = if let Some(place) = place {
                (client, place)
            } else {
                let location = client.where_is(&session)?;
                let place = client.conversation_runtime(&session, &location)?.place;
                let owner = client.conversation_owner(&location).ok_or_else(|| kuvo_box::Error::Unreachable(client.describe()))?;
                (owner, place)
            };
            let context = owner.session_context_and_point(&session, place)?;
            Ok((owner, context))
        };
        let then = move |this: &mut WorkBars, result: kuvo_box::Result<(BoxClient, SessionContext)>, cx: &mut Context<Self>| {
            if this.context_reads != read { return; }
            this.context_heard = true;
            if let Ok((owner, context)) = result {
                this.take_context(owner, context);
            } else {
                this.summarize = None;
            }
            cx.notify();
        };
        if self.live {
            self.spawn(cx, work, then);
        } else {
            let result = work();
            then(self, result, cx);
        }
    }

    fn take_context(&mut self, owner: BoxClient, context: SessionContext) {
        self.context = context.size;
        self.summarize = context.summarize.map(|control| (owner, control));
    }

    fn edit_summary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, control)) = &self.summarize else { return };
        if self.saving_summary || !control.can { return; }
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame().placeholder(control.placeholder.clone()).submits_on_enter(true);
            field.set_text(control.value.clone(), cx);
            field.select_range(0..control.value.len(), cx);
            field
        });
        let events = cx.subscribe(&field, |this, field, event: &TextFieldEvent, cx| {
            if this.saving_summary { return; }
            match event {
                TextFieldEvent::Submit(value) => this.save_summary(value.clone(), cx),
                TextFieldEvent::Cancel => {
                    this.summary_edit = None;
                    this.summarize_failure = None;
                }
                TextFieldEvent::Changed => {
                    this.summarize_failure = None;
                    field.update(cx, |field, cx| field.set_error(None, cx));
                }
            }
            cx.notify();
        });
        window.focus(&field.focus_handle(cx), cx);
        self.summary_edit = Some((field, events));
        self.summarize_failure = None;
        cx.notify();
    }

    fn save_summary(&mut self, value: String, cx: &mut Context<Self>) {
        let Some((owner, control)) = &self.summarize else { return };
        if self.saving_summary || !control.can { return; }
        let (owner, session) = (owner.clone(), self.session.clone());
        self.saving_summary = true;
        self.summarize_failure = None;
        if let Some((field, _)) = &self.summary_edit {
            field.update(cx, |field, cx| field.set_read_only(true, cx));
        }
        cx.notify();
        let work = move || owner.set_summarize_point(&session, &value).map(|context| (owner, context));
        let then = |this: &mut WorkBars, result: kuvo_box::Result<(BoxClient, SessionContext)>, cx: &mut Context<Self>| {
            this.saving_summary = false;
            match result {
                Ok((owner, context)) => {
                    // A GET started before this reply mustn't put the old number back.
                    this.context_reads += 1;
                    this.take_context(owner, context);
                    this.summary_edit = None;
                }
                Err(error) => {
                    let why = kuvo_box::accounts::said(&error);
                    if let Some((field, _)) = &this.summary_edit {
                        field.update(cx, |field, cx| {
                            field.set_read_only(false, cx);
                            field.set_error(Some(why.clone().into()), cx);
                        });
                    }
                    this.summarize_failure = Some(why);
                }
            }
            cx.notify();
        };
        if self.live {
            self.spawn(cx, work, then);
        } else {
            then(self, work(), cx);
        }
    }

    fn after_stop(&mut self, cx: &mut Context<Self>) {
        if self.live {
            self.read_background(cx);
        } else {
            #[cfg(feature = "stand-in")]
            self.read_at_once(cx);
        }
        cx.notify();
    }


}


/// A picture its conversation shows: its id there, its name, and its small copy once read.
#[derive(Clone)]
pub(crate) struct Shown {
    pub id: String,
    pub name: Option<String>,
    pub thumb: Option<std::sync::Arc<gpui::Image>>,
}

struct SessionRow {
    acknowledged: bool,
    id: String,
    title: String,
    state: WorkState,
    provider: Option<String>,
    computer: Option<String>,
}

impl SessionRow {
    fn from_activity(row: &ActivitySession) -> Self {
        Self { acknowledged: false, id: row.session.clone(), title: row.title.clone(), state: row.state, provider: row.provider.clone(), computer: row.computer.clone() }
    }

    fn from_work(session: &WorkSession) -> Self {
        Self {
            id: session.session.clone(),
            title: session.title.clone().unwrap_or_else(|| "Session".into()),
            state: session.state,
            acknowledged: session.acknowledged,
            provider: session.provider.clone(),
            computer: None,
        }
    }
}

/// Draws the box's provider mark. The historical raw provider aliases are accepted for older
/// Activity feeds that already carried a provider field, never inferred from models or accounts.
/// Use the same service icons as the usage rings (Claude, Codex/ChatGPT, Antigravity/Gemini,
/// Grok, Cursor, etc.).
pub(crate) fn session_mark(provider: &str) -> Option<(&'static str, &'static str, Option<gpui::Hsla>)> {
    let base = provider.split('@').next().unwrap_or(provider).trim().to_ascii_lowercase();
    let canonical = match base.as_str() {
        "anthropic" | "claude" | "claude-code" => "claude",
        "openai" | "chatgpt" | "codex" | "codex-cli" => "codex",
        "antigravity" | "antigravity-cli" => "antigravity",
        "xai" | "grok" | "grok-cli" => "grok",
        "github-copilot" | "copilot" => "copilot",
        "ollama-cloud" | "ollama" => "ollama",
        "opencode-go" | "opencode" => "opencode",
        "zai-coding-plan" | "zhipuai" | "zhipuai-coding-plan" | "zai" => "zai",
        other => other,
    };
    let (service, path) = provider_mark(canonical)?;
    let color = provider_mark_color(canonical).or_else(|| kuvo_ui::icon::mark_color(service));
    Some((service, path, color))
}

/// A line of counts as one text for the room there is, and the part of it that waits on you.
fn counts_line(pieces: &[CountPiece], roomy: bool) -> (String, Option<std::ops::Range<usize>>) {
    let (mut line, mut attention) = (String::new(), None);
    for piece in pieces {
        let start = line.len();
        line.push_str(piece.fitting(roomy));
        if piece.attention && attention.is_none() {
            attention = Some(start..line.len());
        }
    }
    (line, attention)
}

impl Focusable for WorkBars {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.trigger_focus.clone()
    }
}

impl Render for WorkBars {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.is_running();
        let c = cx.theme().colors.clone();
        // (Something runs: a dot on the button, while the column that shows it is closed.)
        let dot = (running && !self.shown).then(|| div().absolute().top(px(3.)).right(px(3.))
            .debug_selector(|| "conversation-activity-running".into()).child(status_dot(c.accent)));
        let toggle = self.toggle.clone();
        let button = Button::icon_only(
            "conversation-activity-button", IconName::Activity,
            if running { "Activity · Work in progress" } else { "Activity" },
        )
            .ghost()
            .size(ButtonSize::Medium)
            .icon_size(IconSize::Large)
            .selected(self.shown)
            .track_focus(self.trigger_focus.clone())
            .on_click(move |_, window, cx| if let Some(toggle) = &toggle { toggle(window, cx) });
        // (Pressed while its column is open: tests find that by its mark.)
        let pressed = self.shown.then(|| div().absolute().inset_0().debug_selector(|| "conversation-activity-open".into()));
        div()
            .debug_selector(|| "conversation-activity-button".into())
            .relative()
            .flex_none()
            .child(button)
            .children(dot)
            .children(pressed)
            .into_any_element()
    }
}

/// Filter category for the Outputs drill-down view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    All,
    Images,
    Docs,
    Data,
    Code,
}

impl OutputKind {
    fn slug(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Images => "images",
            Self::Docs => "docs",
            Self::Data => "data",
            Self::Code => "code",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Images => "Images",
            Self::Docs => "Docs",
            Self::Data => "Data",
            Self::Code => "Code",
        }
    }

    fn count_label(self, n: usize) -> String {
        match self {
            Self::All => format!("{n} {}", if n == 1 { "item" } else { "items" }),
            Self::Images => format!("{n} {}", if n == 1 { "image" } else { "images" }),
            Self::Docs => format!("{n} {}", if n == 1 { "document" } else { "documents" }),
            Self::Data => format!("{n} {}", if n == 1 { "data file" } else { "data files" }),
            Self::Code => format!("{n} {}", if n == 1 { "code file" } else { "code files" }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinishedFilter {
    All,
    Failed,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drilldown {
    Outputs(OutputKind),
    FinishedSessions,
    /// All of a section's rows, a few of which the card shows ("Show all 216").
    All(Listed),
}

/// A section the card shows a few rows of, and all of them in a list of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listed {
    Sessions,
    SideChats,
    Processes,
}

impl Listed {
    fn slug(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::SideChats => "side-chats",
            Self::Processes => "processes",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::SideChats => "Side chats",
            Self::Processes => "Processes",
        }
    }
}

/// The Activity column's width beside the chat, as it opens, and the narrowest it gives way to
/// before the chat goes under its own narrowest (the room it's given as the sidebar and the side
/// panel are fitted).
pub const COLUMN_WIDTH: Pixels = px(340.);
pub const COLUMN_NARROWEST: Pixels = px(280.);
/// The narrowest it ever is: at the smallest window (720 px), beside the rail and a bot's strip,
/// the chat still has its narrowest (360 px) rather than the column its own (#5314).
pub const COLUMN_SMALLEST: Pixels = px(248.);
/// Narrower than this, the card's headings say "2 waiting" for "2 waiting for you".
const CARD_ROOMY: Pixels = px(300.);

/// The Activity column, `width` wide right of the chat: the window's own background with the card
/// floating at its top, as tall as what it holds (scrolling within past the column's height). No
/// tab, no `+`, no ×, no frame: only its header button closes it.
pub fn column(card: &Entity<ActivityCard>, width: Pixels) -> AnyElement {
    div()
        .id("activity-column")
        .debug_selector(|| "activity-column".into())
        .flex_none()
        .w(width)
        .h_full()
        .min_h_0()
        .flex()
        .flex_col()
        .p(space::S3)
        .child(card.clone())
        .into_any_element()
}

impl WorkBars {
    /// Its Activity card, made as its column shows it.
    pub fn column(bars: &Entity<WorkBars>, cx: &mut App) -> Entity<ActivityCard> {
        cx.new(|cx| ActivityCard::new(bars, cx))
    }

    /// A section of its card folded, as if its heading was clicked (shots).
    #[cfg(feature = "stand-in")]
    pub fn fold_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.is_folded(Fold::Section(section), cx) {
            self.fold(Fold::Section(section), cx);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{Replies, StandIn};
    use serde_json::json;

    #[test]
    fn an_output_goes_on_the_shelf_its_box_says() {
        let row = json!({ "id": "o1", "path": "/tmp/sales.csv", "name": "sales.csv", "kind": "document",
            "shelf": "data", "type": "text/csv", "latest": { "n": 1 } });
        assert_eq!(output_kind(&serde_json::from_value::<Artifact>(row).unwrap()), OutputKind::Data);
    }

    /// Rows come from the one feed as its box sends them, and an unchanged feed leaves them be.
    #[gpui::test]
    fn session_rows_are_the_feeds_and_are_kept_when_it_is_unchanged(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1000.);
        cx.update(|cx| {
            let bars = cx.new(|cx| WorkBars::new(BoxClient::new(stand_in.clone()), BoxClient::new(stand_in), "ses_mira".into(), false, cx));
            bars.update(cx, |bars, cx| {
                bars.set_bot(Some("bot_mira".into()), cx);
                let background: Background = serde_json::from_value(json!({ "atWork": false, "finished": [
                    { "session": "ses_dark", "title": "Dark mode", "folder": "/w", "startedBy": "bot_mira", "depth": 1, "state": "failed", "started": 1, "tokens": 0 }
                ], "activity": {
                    "working": 2, "asking": 1, "sessions": [
                        { "session": "ses_signup", "title": "Sign-up", "state": "working" },
                        { "session": "ses_cms", "title": "CMS", "state": "asking" },
                        { "session": "ses_extra", "title": "On another computer", "state": "working", "computer": "peer" },
                        { "session": "ses_sub", "title": "A subagent", "state": "working", "subagent": true }
                    ]
                }})).unwrap();
                bars.take_background(background.clone(), cx);
                let first = bars.active_rows.clone();
                assert_eq!(first.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["ses_signup", "ses_cms", "ses_extra"]);
                assert_eq!(bars.recent_rows.iter().map(|row| (row.id.as_str(), row.state)).collect::<Vec<_>>(), [("ses_dark", WorkState::Failed)]);
                // (The bot's sessions at work are its own rows: the dot is what the box says.)
                assert!(!bars.is_running());
                bars.take_background(background, cx);
                assert!(Rc::ptr_eq(&first, &bars.active_rows));
            });
        });
    }

    /// A live popover draws nothing until its box has said what runs for the conversation, or
    /// that it couldn't: until then it shows it loading.
    #[gpui::test]
    fn the_popover_waits_until_what_runs_is_heard(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1000.);
        cx.update(|cx| {
            let bars = cx.new(|cx| WorkBars::new(BoxClient::new(stand_in.clone()), BoxClient::new(stand_in.clone()), "ses_mira".into(), true, cx));
            bars.update(cx, |bars, cx| {
                assert!(!bars.heard(), "nothing said yet");
                bars.take_background_update(Followed::Failed(kuvo_box::Error::Unreachable("offline".into())), cx);
                assert!(bars.heard(), "a box that couldn't say is heard too: no endless loading");
            });
        });
    }

    /// A feed its box turns down keeps what it said last, but no dot says anything's at work now;
    /// the next word it says is drawn again.
    #[gpui::test]
    fn a_failed_feed_keeps_its_rows_and_drops_its_dot(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1000.);
        cx.update(|cx| {
            let bars = cx.new(|cx| WorkBars::new(BoxClient::new(stand_in.clone()), BoxClient::new(stand_in), "ses_mira".into(), false, cx));
            bars.update(cx, |bars, cx| {
                let background: Background = serde_json::from_value(json!({ "atWork": true, "finished": [], "commands": [], "activity": {
                    "working": 1, "asking": 0, "sessions": [{ "session": "ses_signup", "title": "Sign-up", "state": "working" }]
                }})).unwrap();
                bars.take_background(background.clone(), cx);
                assert!(bars.is_running());
                bars.take_background_update(Followed::Failed(kuvo_box::Error::Unreachable("offline".into())), cx);
                assert!(!bars.is_running());
                assert_eq!(bars.active_rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["ses_signup"]);
                bars.take_background(background, cx);
                assert!(bars.is_running());
            });
        });
    }

    #[test]
    fn a_live_update_refreshes_the_loaded_range_using_new_cursors() {
        fn page(ids: &[&str], next: Option<&str>) -> Outputs {
            serde_json::from_value(json!({
                "artifacts": ids.iter().map(|id| json!({
                    "id": id, "path": "/tmp/output", "name": "output",
                    "kind": "file", "shelf": "docs", "type": "text/plain", "latest": {"n": 1}
                })).collect::<Vec<_>>(),
                "next": next,
            })).unwrap()
        }
        let updated = refresh_outputs(page(&["new", "a"], Some("after-a")), 3, |cursor| match cursor {
            "after-a" => Ok(page(&["b", "c"], Some("after-c"))),
            "after-c" => Ok(page(&["d", "e"], Some("after-e"))),
            _ => Err("unexpected cursor"),
        }).unwrap();
        assert_eq!(updated.artifacts.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["new", "a", "b", "c", "d", "e"]);
        assert_eq!(updated.next.as_deref(), Some("after-e"));
    }

    #[test]
    fn a_computer_missing_from_an_earlier_page_stays_noted_once_until_the_first_page_is_read_again() {
        fn page(id: &str, next: Option<&str>, lokum: &str) -> Outputs {
            let mut said = json!({ "id": "key_lokum", "name": "lokum", "state": lokum });
            if lokum != "there" {
                said["message"] = json!(format!("lokum is {lokum}."));
            }
            serde_json::from_value(json!({
                "artifacts": [{ "id": id, "path": "/tmp/output", "name": "output", "kind": "file", "shelf": "docs", "type": "text/plain", "latest": {"n": 1} }],
                "next": next,
                "computers": [{ "id": "key_here", "name": "MacBook Pro", "here": true, "state": "here" }, said],
            })).unwrap()
        }
        let notes = |outputs: &Outputs| outputs.notes().map(str::to_owned).collect::<Vec<_>>();
        // Away for the first page, older for the second, there for the third (its older rows only):
        // its newest rows are still left out, so its latest words stay, once.
        let loaded = refresh_outputs(page("a", Some("after-a"), "away"), 3, |cursor| match cursor {
            "after-a" => Ok(page("b", Some("after-b"), "older")),
            "after-b" => Ok(page("c", None, "there")),
            _ => Err("unexpected cursor"),
        }).unwrap();
        assert_eq!(notes(&loaded), ["lokum is older."]);
        // Read again from the first page, where it answers: nothing's left out.
        let again = refresh_outputs(page("a", Some("after-a"), "there"), 2, |_| Ok::<_, ()>(page("b", None, "there"))).unwrap();
        assert!(notes(&again).is_empty());
    }

    #[test]
    fn files_with_one_name_are_told_apart_by_their_folders() {
        let listed: Vec<Artifact> = serde_json::from_value(json!([
            { "id": "a", "path": "/w/gpui/kuvo/src/fleet.rs", "name": "fleet.rs", "kind": "code", "shelf": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "b", "path": "/w/gpui/kuvo/tests/fleet.rs", "name": "fleet.rs", "kind": "code", "shelf": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "c", "path": "/w/gpui/kuvo/src/lib.rs", "name": "lib.rs", "kind": "code", "shelf": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "d", "path": "/w/one/src/mod.rs", "name": "mod.rs", "kind": "code", "shelf": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "e", "path": "/w/two/src/mod.rs", "name": "mod.rs", "kind": "code", "shelf": "code", "type": "text/plain", "latest": { "n": 1 } },
        ])).unwrap();
        let told = telling_folders(&listed);
        assert_eq!(told.get("a").map(String::as_str), Some("src"));
        assert_eq!(told.get("b").map(String::as_str), Some("tests"));
        assert_eq!(told.get("c"), None, "a name only one has needs no folder");
        assert_eq!((told.get("d").map(String::as_str), told.get("e").map(String::as_str)), (Some("one/src"), Some("two/src")));
    }

    /// A line is drawn as its box words it, shorter in a narrow card, only what waits on you marked.
    #[test]
    fn a_line_of_counts_marks_only_what_waits_on_you() {
        let pieces = |value: serde_json::Value| serde_json::from_value::<Vec<CountPiece>>(value).unwrap();
        let mixed = pieces(json!([{ "text": "1 waiting for you", "short": "1 waiting", "attention": true }, { "text": " · 2 working" }]));
        assert_eq!(counts_line(&mixed, true), ("1 waiting for you · 2 working".into(), Some(0..17)));
        assert_eq!(counts_line(&mixed, false), ("1 waiting · 2 working".into(), Some(0..9)), "a narrow card says it shorter");
        assert_eq!(counts_line(&pieces(json!([{ "text": "24 done" }])), false), ("24 done".into(), None));
        assert_eq!(counts_line(&[], true), (String::new(), None));
    }

    #[test]
    fn strip_captions_drops_shared_long_prefix_and_extension_for_distinct_labels() {
        let captions = strip_captions(&[
            "screens-insights-overview-light.png",
            "screens-insights-overview-dark.png",
            "screens-computer-pairing-waiting-light.png",
        ]);
        assert_eq!(captions, vec!["insights-light", "insights-dark", "computer-light"]);
        assert_eq!(captions.iter().collect::<HashSet<_>>().len(), 3);
    }

    #[test]
    fn strip_captions_keeps_differing_part_when_three_names_share_same_prefix_and_suffix() {
        let short = strip_captions(&[
            "screens-settings-models-providers-light.png",
            "screens-settings-models-accounts-light.png",
            "screens-settings-models-defaults-light.png",
        ]);
        assert_eq!(short, vec!["providers-light", "accounts-light", "defaults-light"]);

        let long = strip_captions(&[
            "screens-settings-models-providers-overview-light.png",
            "screens-settings-models-accounts-overview-light.png",
            "screens-settings-models-defaults-overview-light.png",
        ]);
        assert_eq!(long, vec!["providers", "accounts", "defaults"]);
        assert_eq!(long.iter().collect::<HashSet<_>>().len(), 3);
    }

    #[test]
    fn strip_captions_disambiguates_colliding_outer_tokens() {
        let captions = strip_captions(&[
            "screens-insights-alpha-overview-light.png",
            "screens-insights-beta-overview-light.png",
            "screens-insights-gamma-overview-light.png",
        ]);
        assert_eq!(captions, vec!["alpha", "beta", "gamma"]);
        assert_eq!(captions.iter().collect::<HashSet<_>>().len(), 3);
    }

    #[test]
    fn session_icon_choice_matches_usage_ring_marks_for_providers_models_and_accounts() {
        // Explicit agent/provider IDs (including account-scoped keys) map to usage-ring marks.
        assert_eq!(
            session_mark("claude-code").map(|(s, p, _)| (s, p)),
            Some(("claude", "marks/claude.svg")),
        );
        assert_eq!(
            session_mark("anthropic@work").map(|(s, p, _)| (s, p)),
            Some(("claude", "marks/claude.svg")),
        );
        assert_eq!(
            session_mark("codex-cli@personal").map(|(s, p, _)| (s, p)),
            Some(("codex", "marks/codex.svg")),
        );
        assert_eq!(
            session_mark("openai").map(|(s, p, _)| (s, p)),
            Some(("codex", "marks/codex.svg")),
        );
        assert_eq!(
            session_mark("chatgpt").map(|(s, p, _)| (s, p)),
            Some(("codex", "marks/codex.svg")),
        );
        assert_eq!(
            session_mark("google").map(|(s, p, _)| (s, p)),
            Some(("google", "marks/providers/google.svg")),
        );
        assert_eq!(
            session_mark("gemini-cli").map(|(s, p, _)| (s, p)),
            Some(("google", "marks/providers/google.svg")),
        );
        assert_eq!(
            session_mark("antigravity-cli").map(|(s, p, _)| (s, p)),
            Some(("antigravity", "marks/antigravity.svg")),
        );
        assert_eq!(
            session_mark("xai").map(|(s, p, _)| (s, p)),
            Some(("grok", "marks/grok.svg")),
        );
        assert_eq!(
            session_mark("grok-cli").map(|(s, p, _)| (s, p)),
            Some(("grok", "marks/grok.svg")),
        );


    }
}
