//! Conversation activity: a column of its own right of the chat, opened and closed only by its
//! header button, holding one floating card of the sections chosen (Customize, kept by this
//! computer's box). The chat narrows to make room for it, and it stays open while you read,
//! scroll, type and click in the chat. The activity feeds stay live while it's closed.
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle,
    Focusable, InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, WeakEntity,
    Window, div, prelude::FluentBuilder as _, px, relative,
};
use kuvo_box::areas::Look;
use kuvo_box::artifacts::{Artifact, Outputs, Version};
use kuvo_box::background::{Activity, ActivitySession, Background};
use kuvo_box::bots::{Work, WorkChanged, WorkSession, WorkState};
use kuvo_box::follow::Followed;
use kuvo_box::session_context::{ContextSize, SessionContext, Summarize, short_tokens};
use kuvo_box::{BoxClient, Follow, Where};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextRow, TypeSize,
    icon::{Mark, provider_mark, provider_mark_color},
    menu::{PopoverMenu, PopoverMenuHandle, Tooltip},
    small::status_dot,
    text_field::{TextField, TextFieldEvent},
    theme::{radius, space},
};

use crate::activity_sections::{Section, Sections};
use crate::wakes::{self, WakeSchedule};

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
    background: Background,
    background_fresh: bool,
    last_activity_from_work: bool,
    work_connected: bool,
    work_fresh: bool,
    work_target: Option<f64>,
    work_pending: bool,
    stopping_all: bool,
    legacy_activity: Activity,
    /// What its box said of it at least once (or couldn't): the popover draws once all have.
    background_heard: bool,
    work_heard: bool,
    /// Sessions at work for it (its subagents are counted apart, in `subagent_rows`).
    active_rows: Rc<[SessionRow]>,
    subagent_rows: Rc<[SessionRow]>,
    recent_rows: Rc<[SessionRow]>,
    /// The client of this computer's box, which keeps the card's sections.
    nearest: BoxClient,
    work: Option<Work>,
    /// Its Activity column is on screen.
    shown: bool,
    /// Its conversation's view: the pictures it shows, read only while its Activity column is
    /// there, and opened among them all.
    conversation: Option<WeakEntity<crate::conversation::ConversationView>>,
    toggle: Option<ActivityToggle>,
    trigger_focus: FocusHandle,
    wakes: Option<wakes::Status>,
    wake_computer: String,
    now: Option<f64>,
    stopping: HashSet<String>,
    failure: Option<String>,
    /// The latest read of each, so an older one coming back late is left.
    background_reads: u64,
    work_reads: u64,
    opener: Option<Opener>,
    group_opener: Option<GroupOpener>,
    panel: Option<PanelOpener>,
    bot_look: Option<BotLook>,
    _background_follow: Option<Follow<Followed<Background>>>,
    _work_follow: Option<Follow<Followed<WorkChanged>>>,
    /// When the bot's work was last said to change, as last seen.
    work_seen: Option<f64>,
    /// Where the conversation lives on its box, once known (its context is read there).
    place: Option<Where>,
    /// How full its context is, as its box last said (none: it doesn't say, or not yet measured).
    context: Option<ContextSize>,
    /// Where it's summarized by itself, to pick in the popover, as its box offers it.
    summarize: Option<Summarize>,
    /// Why the summarize point picked last didn't take, in its box's words.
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
            background_fresh: false,
            last_activity_from_work: false,
            work_connected: false,
            work_fresh: false,
            work_target: None,
            work_pending: false,
            stopping_all: false,
            legacy_activity: Activity::default(),
            background_heard: false,
            work_heard: false,
            active_rows: Rc::from([]),
            subagent_rows: Rc::from([]),
            recent_rows: Rc::from([]),
            nearest,
            work: None,
            shown: false,
            conversation: None,
            toggle: None,
            trigger_focus: cx.focus_handle(),
            wakes: None,
            wake_computer: String::new(),
            now: None,
            stopping: HashSet::new(),
            failure: None,
            background_reads: 0,
            work_reads: 0,
            opener: None,
            group_opener: None,
            panel: None,
            bot_look: None,
            _background_follow: None,
            _work_follow: None,
            work_seen: None,
            place: None,
            context: None,
            summarize: None,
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
            if shown && crate::activity_sections::shown(Section::Context, cx) {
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

    pub(crate) fn set_wakes(&mut self, wakes: Option<wakes::Status>, computer: String, now: Option<f64>, cx: &mut Context<Self>) {
        if self.wakes != wakes || self.wake_computer != computer || self.now != now {
            self.wakes = wakes;
            self.wake_computer = computer;
            self.now = now;
            cx.notify();
        }
    }

    pub(crate) fn tick_wakes(&self, cx: &mut Context<Self>) {
        if self.wakes.is_some() && self.shown {
            cx.notify();
        }
    }

    fn wake_label(&self) -> Option<String> {
        self.wakes.as_ref()?.chip_label(self.now.unwrap_or_else(crate::time::now_ms))
    }

    fn wake_source(&self) -> wakes::Source {
        wakes::Source { client: self.client.clone(), session: self.session.clone(), computer: self.wake_computer.clone(), live: self.live, now: self.now }
    }

    /// The bot this conversation is (none: not a bot's): its activity follows its work.
    pub fn set_bot(&mut self, bot: Option<String>, cx: &mut Context<Self>) {
        if self.bot == bot {
            return;
        }
        self.bot = bot.clone();
        self.work = None;
        self.work_connected = false;
        self.work_fresh = false;
        self.work_target = None;
        self.work_pending = false;
        self.work_heard = false;
        self.rebuild_sessions();
        self.work_reads += 1;
        self._work_follow = None;
        self.work_seen = None;
        cx.notify();
        let Some(bot) = bot.filter(|_| self.live) else { return };
        let follow = self.client.follow_work_changes();
        let updates = follow.updates().clone();
        self._work_follow = Some(follow);
        self.tasks.push(cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let went = this.update(cx, |this, cx| {
                    if this.bot.as_deref() != Some(bot.as_str()) { return; }
                    match update {
                        Followed::Now(changes) => this.work_changed(changes.changed.get(&bot).copied(), cx),
                        Followed::Failed(_) => this.work_disconnected(cx),
                    }
                });
                if went.is_err() {
                    break;
                }
            }
        }));
    }

    /// What it asks changed (a subagent waiting on you, or not): what runs is read again.
    pub fn asks_changed(&mut self, cx: &mut Context<Self>) {
        if self.live && !self.activity().sessions.is_empty() {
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

    fn work_disconnected(&mut self, cx: &mut Context<Self>) {
        self.work_heard = true;
        self.work_reads += 1;
        self.work_pending = false;
        self.work_connected = false;
        self.work_stale();
        cx.notify();
    }

    fn work_stale(&mut self) {
        if std::mem::replace(&mut self.work_fresh, false) {
            self.rebuild_sessions();
        }
    }

    fn work_changed(&mut self, at: Option<f64>, cx: &mut Context<Self>) {
        self.work_connected = true;
        if self.work_target == at && self.work_pending { return; }
        self.work_target = at;
        if !self.work_fresh || self.work_seen != at {
            self.read_work(cx);
        }
    }

    fn read_work(&mut self, cx: &mut Context<Self>) {
        let Some(bot) = self.bot.clone().filter(|_| self.work_connected) else { return };
        self.work_reads += 1;
        let (read, at) = (self.work_reads, self.work_target);
        self.work_pending = true;
        let client = self.client.clone();
        self.spawn(cx, move || client.bot_work(&bot), move |this, work, cx| {
            if this.work_reads != read { return; }
            this.work_pending = false;
            if let Ok(work) = work {
                this.work_seen = at;
                this.take_work(work);
            } else {
                this.work_heard = true;
                this.work_stale();
                // An unchanged feed may produce no more events after this failed detail read.
                this.tasks.push(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    this.update(cx, |this, cx| {
                        if this.work_reads == read {
                            this.read_work(cx);
                        }
                    }).ok();
                }));
            }
            cx.notify();
        });
    }

    fn take_background_update(&mut self, update: Followed<Background>, cx: &mut Context<Self>) {
        match update {
            Followed::Now(background) => self.take_background(background, cx),
            Followed::Failed(_) => {
                self.background_heard = true;
                self.background_reads += 1;
                if std::mem::replace(&mut self.background_fresh, false) {
                    self.rebuild_sessions();
                }
                cx.notify();
            }
        }
    }

    /// What runs for it besides its turn, as its box said.
    pub fn take_background(&mut self, background: Background, cx: &mut Context<Self>) {
        let sessions_changed = !self.background_fresh || self.background.activity != background.activity
            || (background.activity.is_none() && self.background.subagents != background.subagents);
        self.background_fresh = true;
        self.background_heard = true;
        self.background = background;
        if sessions_changed {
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
        if let Some(bot) = &self.bot {
            match self.client.bot_work(bot) {
                Ok(work) => self.take_work(work),
                Err(_) => self.work_stale(),
            }
        }
        cx.notify();
    }

    pub fn background(&self) -> &Background {
        &self.background
    }

    /// Its box has said what runs for it (and its bot's work, for a bot's conversation), or that it
    /// couldn't: before then the popover shows it loading rather than drawing part of it.
    fn heard(&self) -> bool {
        !self.live || (self.background_heard && (self.bot.is_none() || self.work_heard))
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

    fn activity(&self) -> &Activity {
        self.box_activity().unwrap_or(&self.legacy_activity)
    }

    /// The questions waiting on this conversation now, as its box names them (not its subagents'):
    /// each asking session, and the message here that tells of its question.
    pub fn waiting_questions(&self) -> HashMap<String, String> {
        self.activity()
            .sessions
            .iter()
            .filter(|row| row.state == WorkState::Asking && !row.subagent)
            .filter_map(|row| Some((row.session.clone(), row.asking.clone()?)))
            .collect()
    }

    fn box_activity(&self) -> Option<&Activity> {
        let background = self.background.activity.as_ref();
        let work = self.work.as_ref().and_then(|work| work.activity.as_ref());
        if self.last_activity_from_work { work.or(background) } else { background.or(work) }
    }

    fn fresh_activity(&self) -> Option<&Activity> {
        self.background.activity.as_ref().filter(|_| self.background_fresh)
            .or_else(|| self.work.as_ref().filter(|_| self.work_fresh)?.activity.as_ref())
    }

    fn is_running(&self) -> bool {
        if self.background_fresh && !self.background.commands.is_empty() {
            return true;
        }
        if let Some(activity) = self.fresh_activity() {
            return activity.working > 0;
        }
        (self.background_fresh && self.background.subagents.iter().any(|row| !row.asking))
            || (self.work_fresh && self.work.iter().flat_map(|work| &work.sessions)
                .any(|row| row.session != self.session && row.state == WorkState::Working))
    }

    fn take_work(&mut self, work: Work) {
        self.work_heard = true;
        let changed = !self.work_fresh || self.work.as_ref() != Some(&work);
        self.work_fresh = true;
        self.work = Some(work);
        if changed { self.rebuild_sessions(); }
    }

    fn rebuild_sessions(&mut self) {
        if self.background_fresh && self.background.activity.is_some() {
            self.last_activity_from_work = false;
        } else if self.work_fresh && self.work.as_ref().is_some_and(|work| work.activity.is_some()) {
            self.last_activity_from_work = true;
        }
        let sessions = self.work.as_ref().map_or(&[][..], |work| &work.sessions);
        // Older boxes give the two feeds separately. Only use their legacy rows until a box
        // supplies the combined list with its own counts.
        if self.box_activity().is_none() {
            let mut activity = Activity::default();
            let mut ids = HashSet::new();
            for session in sessions.iter().filter(|row| row.session != self.session && row.is_at_work()) {
                ids.insert(session.session.as_str());
                activity.sessions.push(ActivitySession { session: session.session.clone(), title: session.title.clone().unwrap_or_else(|| "Session".into()), state: session.state, computer: None, subagent: false, asking: None, provider: session.provider.clone() });
            }
            for subagent in self.background.subagents.iter().filter(|row| row.session != self.session && ids.insert(&row.session)) {
                let state = if subagent.asking { WorkState::Asking } else { WorkState::Working };
                activity.sessions.push(ActivitySession { session: subagent.session.clone(), title: subagent.title.clone().unwrap_or_else(|| "Subagent".into()), state, computer: None, subagent: true, asking: None, provider: subagent.provider.clone() });
            }
            activity.asking = activity.sessions.iter().filter(|row| row.state == WorkState::Asking).count();
            activity.working = activity.sessions.len() - activity.asking;
            self.legacy_activity = activity;
        }
        // (Each row's mark is what its box says its model is from, in the same list: drawn as the
        // row first shows, never read after it. A bot's work, from an older box, says it there.)
        let (subagents, active): (Vec<_>, Vec<_>) = self.activity().sessions.iter().map(|row| {
            let provider = row.provider.clone();
            SessionRow { id: row.session.clone(), title: row.title.clone(), state: row.state, provider, computer: row.computer.clone(), subagent: row.subagent }
        }).partition(|row| row.subagent);
        let recent = sessions.iter().filter(|session| session.session != self.session
            && matches!(session.state, WorkState::Finished | WorkState::Failed | WorkState::Stopped)
            && !active.iter().chain(&subagents).any(|row| row.id == session.session))
            .map(SessionRow::from_work).collect::<Vec<_>>();
        self.active_rows = active.into();
        self.subagent_rows = subagents.into();
        self.recent_rows = recent.into();
    }

    /// Opens a session's conversation (on its computer), to watch it and talk to it.
    /// Opens `session`'s conversation, once what's under way here has ended (a row's click holds
    /// this conversation's Activity, which opening another one tells it's no longer shown).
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
        self.spawn(cx, move || client.stop_session(&id, &[]), move |this, result, cx| {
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
        let work = move || -> kuvo_box::Result<(Where, SessionContext)> {
            if let Some(place) = place {
                return Ok((place, client.session_context_and_point(&session, place)?));
            }
            let location = client.where_is(&session)?;
            let place = client.conversation_runtime(&session, &location)?.place;
            let owner = client.conversation_owner(&location).ok_or_else(|| kuvo_box::Error::Unreachable(client.describe()))?;
            Ok((place, owner.session_context_and_point(&session, place)?))
        };
        let then = move |this: &mut WorkBars, result: kuvo_box::Result<(Where, SessionContext)>, cx: &mut Context<Self>| {
            if this.context_reads != read { return; }
            this.context_heard = true;
            if let Ok((place, context)) = result {
                this.place = Some(place);
                this.context = context.size;
                this.summarize = context.summarize;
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

    /// Picks where conversations are summarized (a choice's id), through its box's setting, then
    /// reads its context again for where the box puts the mark now.
    fn pick_summarize(&mut self, choice: String, cx: &mut Context<Self>) {
        if self.summarize.as_ref().is_some_and(|summarize| summarize.value == choice) {
            return;
        }
        self.summarize_failure = None;
        let client = self.client.clone();
        let work = move || client.pick_summarize_point(&choice);
        let then = |this: &mut WorkBars, result: kuvo_box::Result<()>, cx: &mut Context<Self>| {
            if let Err(error) = result {
                this.summarize_failure = Some(kuvo_box::accounts::said(&error));
            }
            this.read_context(cx);
            cx.notify();
        };
        if self.live {
            self.spawn(cx, work, then);
        } else {
            let result = work();
            then(self, result, cx);
        }
    }

    fn after_stop(&mut self, cx: &mut Context<Self>) {
        if self.live {
            self.read_background(cx);
            self.read_work(cx);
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
    id: String,
    title: String,
    state: WorkState,
    provider: Option<String>,
    computer: Option<String>,
    subagent: bool,
}

impl SessionRow {
    fn from_work(session: &WorkSession) -> Self {
        Self {
            id: session.session.clone(),
            title: session.title.clone().unwrap_or_else(|| "Session".into()),
            state: session.state,
            provider: session.provider.clone(),
            computer: None,
            subagent: false,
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

/// A heading's words from the box's counts, what waits on you first: ("1 waiting for you",
/// " · 3 working"), "1 waiting" in a narrow card. The working words give way as room runs out, the
/// waiting ones never do (#5314). The box should send them (#5293); until then, written here and
/// only here.
fn counts_words(working: usize, asking: usize, roomy: bool) -> (Option<String>, Option<String>) {
    let waiting = (asking > 0).then(|| if roomy { format!("{asking} waiting for you") } else { format!("{asking} waiting") });
    let working = (working > 0).then(|| if asking > 0 { format!(" · {working} working") } else { format!("{working} working") });
    (waiting, working)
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

/// How its Activity column is shown, for shots: as it opens, or with one part of it open.
#[cfg(feature = "stand-in")]
impl ActivityCard {
    /// Customize showing in it.
    pub fn customize(&mut self, cx: &mut Context<Self>) {
        self.customizing = true;
        cx.notify();
    }

    /// `session`'s row drawn as if pointed at, its stop shown.
    pub fn point_at_session(&mut self, session: &str, cx: &mut Context<Self>) {
        self.pointed = Some(session.to_owned());
        cx.notify();
    }

    /// Held loading, as it shows until every section has been read.
    pub fn hold_loading(&mut self, cx: &mut Context<Self>) {
        self.held_loading = true;
        cx.notify();
    }

    /// The summarize point's menu open over it.
    pub fn pick_summarize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bars) = self.activity.upgrade() else { return };
        let Some(summarize) = bars.read(cx).summarize.clone() else { return };
        let menu = summarize_menu(summarize, self.activity.clone(), cx);
        self.summarize_menu.open(menu, window, cx);
        cx.notify();
    }

    /// All of its sessions at work, or its commands, in a list of their own.
    pub fn list_all(&mut self, processes: bool, cx: &mut Context<Self>) {
        self.drilldown = Some(Drilldown::All(if processes { Listed::Processes } else { Listed::Sessions }));
        cx.notify();
    }

    /// Its outputs of one kind, all of them.
    pub fn show_outputs(&mut self, kind: OutputKind, window: &mut Window, cx: &mut Context<Self>) {
        let (client, live) = (self.client.clone(), self.live);
        self.show_outputs_kind_with(kind, client, live, window, cx);
    }
}

/// The most pictures Outputs' row holds: as many [`TILE`]s, [`space::S1_5`] apart, as fit the
/// widest card ([`COLUMN_WIDTH`] less its padding: 286 px) …
const STRIP_IMAGES: usize = 4;
/// … and as fit the smallest ([`COLUMN_SMALLEST`]: 194 px).
const STRIP_FITS_NARROWEST: usize = 2;
/// The most pictures the Pictures section shows before how many more.
const PICTURES_SHOWN: usize = 8;
/// A picture's or an image output's small tile, as D1 draws them.
const TILE: (f32, f32) = (64., 44.);
/// The most subagent marks in the Subagents row, each once.
const SUBAGENT_MARKS: usize = 4;
const GRID_THUMB_LIMIT: usize = 24;
const RECENT_FILES: usize = 3;
/// The most rows a section shows before "Show all" (Sessions, Side chats, Processes).
const INLINE_ROWS: usize = 5;
/// A row's height in the card and in its lists.
const ROW_HEIGHT: Pixels = px(30.);
const FINISHED_PAGE_SIZE: usize = 20;

enum Preview {
    Loading,
    Text(String),
    CurrentFile(String),
    Message(String),
}

/// A conversation's Activity, drawn in its column beside the conversation.
pub struct ActivityCard {
    /// Its conversation's box, the conversation, and whether it follows the box (else it reads
    /// at once: tests and shots).
    client: BoxClient,
    session: String,
    live: bool,
    activity: WeakEntity<WorkBars>,
    focus: FocusHandle,
    drilldown: Option<Drilldown>,
    finished_filter: FinishedFilter,
    finished_limit: usize,
    finished_search: Entity<TextField>,
    _finished_search_sub: Subscription,
    outputs: Option<Outputs>,
    output_pictures: Option<Outputs>,
    outputs_failed: bool,
    thumbnails: HashMap<String, (Version, Option<std::sync::Arc<gpui::Image>>)>,
    thumb_requests: Vec<(String, Version)>,
    /// How wide the Outputs row of pictures was drawn, as many tiles as it holds say how many more
    /// there are (drawn again once it's measured).
    strip_width: std::rc::Rc<std::cell::Cell<Pixels>>,
    /// How wide the card was drawn, as its headings' words fit it.
    card_width: std::rc::Rc<std::cell::Cell<Pixels>>,
    reading_thumbs: Vec<Task<()>>,
    preview: Option<(String, Preview)>,
    reading: Option<Task<()>>,
    more: Option<Task<()>>,
    loaded_pages: usize,
    picture_pages: usize,
    picture_more: Option<Task<()>>,
    wake_schedule: Option<Entity<WakeSchedule>>,
    /// Draws again as its schedule is read (it waits for it before drawing).
    _wake_read: Option<Subscription>,
    /// Where its wake-ups and watches are read: the conversation's.
    wake_source: wakes::Source,
    _activity_subscription: Subscription,
    _outputs: Option<(Follow<Followed<Outputs>>, Task<()>)>,
    _output_pictures: Option<(Follow<Followed<Outputs>>, Task<()>)>,
    /// The conversation's side chats, followed while the popover's open.
    side: Option<kuvo_box::side_chats::SideThreads>,
    /// Its side chats were read, or couldn't be, or its box keeps none.
    side_heard: bool,
    _side: Option<(Follow<Followed<kuvo_box::side_chats::SideThreads>>, Task<()>)>,
    /// Its subagents at work and done, as its box lists them (none: a box from before).
    subagents: Option<kuvo_box::subagents::Subagents>,
    subagents_heard: bool,
    _subagents: Option<(Follow<Followed<kuvo_box::subagents::Subagents>>, Task<()>)>,
    /// Which sections it shows, as this computer's box keeps them.
    sections: Entity<Sections>,
    _sections: Subscription,
    /// Customize shows in its place: a switch a section.
    customizing: bool,
    /// Its tab isn't on screen: it follows nothing meanwhile.
    paused: bool,
    _conversation: Option<Subscription>,
    /// The summarize point's menu, while it's open (the card stays open under it).
    summarize_menu: PopoverMenuHandle,
    /// Held loading, to show how it looks (shots).
    #[cfg(feature = "stand-in")]
    held_loading: bool,
    /// The session row the pointer is on: only it has its stop, so no hidden stop takes focus.
    pointed: Option<String>,
}

impl Focusable for ActivityCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ActivityCard {
    fn new(activity: &Entity<WorkBars>, cx: &mut Context<Self>) -> Self {
        let bars = activity.read(cx);
        let (source, nearest) = (bars.wake_source(), bars.nearest.clone());
        Self::with_source(activity, source, nearest, cx)
    }

    /// Follows what each section shown needs, and stops following what a hidden one did: a
    /// hidden section starts nothing, and showing it starts it (live; else it's read at once).
    fn follow_shown(&mut self, cx: &mut Context<Self>) {
        if self.paused {
            return;
        }
        let (client, session, live) = (self.client.clone(), self.session.clone(), self.live);
        // What it made.
        if !self.shows(Section::Outputs, cx) {
            self._outputs = None;
            self._output_pictures = None;
        } else if live && self._outputs.is_none() {
            let follow = client.follow_session_outputs(&session);
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if this.update(cx, |this, cx| this.take_outputs(update, cx)).is_err() {
                        break;
                    }
                }
            });
            self._outputs = Some((follow, task));
            if let Some(follow) = client.follow_session_output_pictures(&session) {
                let updates = follow.updates().clone();
                let fetch_client = client.clone();
                let task = cx.spawn(async move |this, cx| {
                    while let Ok(update) = updates.recv().await {
                        if this.update(cx, |this, cx| {
                            if let Followed::Now(page) = update {
                                this.take_output_pictures(page, fetch_client.clone(), cx);
                            }
                        }).is_err() { break; }
                    }
                });
                self._output_pictures = Some((follow, task));
            } else {
                self.output_pictures = None;
                self.picture_pages = 1;
                self.picture_more = None;
            }
        } else if !live && self.outputs.is_none() && !self.outputs_failed {
            self.output_pictures = client.session_output_pictures(&session, None).and_then(Result::ok);
            let outputs = client.session_outputs(&session, None);
            self.take_outputs_with(match outputs { Ok(page) => Followed::Now(page), Err(error) => Followed::Failed(error) }, client.clone(), false, cx);
        }
        // Its side chats, where its box keeps them as threads.
        if !self.shows(Section::SideChats, cx) || !client.gate().has(kuvo_box::side_chats::SIDE_CHATS) {
            self._side = None;
        } else if live && self._side.is_none() {
            let follow = client.follow_side_threads(&session);
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    let taken = this.update(cx, |this, cx| {
                        this.side_heard = true;
                        if let Followed::Now(threads) = update {
                            this.side = Some(threads);
                        }
                        cx.notify();
                    });
                    if taken.is_err() {
                        break;
                    }
                }
            });
            self._side = Some((follow, task));
        } else if !live && !self.side_heard {
            self.side = client.side_threads(&session).ok();
            self.side_heard = true;
        }
        // Its subagents, at work and done, for the compact row that opens the side panel's tab.
        if !self.shows(Section::Subagents, cx) || !client.gate().has(kuvo_box::subagents::SUBAGENTS) {
            self._subagents = None;
        } else if live && self._subagents.is_none() {
            let follow = client.follow_subagents(&session);
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    let taken = this.update(cx, |this, cx| {
                        this.subagents_heard = true;
                        if let Followed::Now(list) = update {
                            this.subagents = Some(list);
                        }
                        cx.notify();
                    });
                    if taken.is_err() {
                        break;
                    }
                }
            });
            self._subagents = Some((follow, task));
        } else if !live && !self.subagents_heard {
            self.subagents = client.subagents(&session).ok();
            self.subagents_heard = true;
        }
        // Its wake-ups' schedule, read only while shown (or opened from its chip).
        // Its wake-ups and watches, whether or not it's a bot's: the section shows once its box
        // lists any.
        if !self.shows(Section::WakeUps, cx) {
            self.wake_schedule = None;
            self._wake_read = None;
        } else if self.wake_schedule.is_none() {
            let schedule = cx.new(|cx| WakeSchedule::embedded(self.wake_source.clone(), cx));
            self._wake_read = Some(cx.observe(&schedule, |_, _, cx| cx.notify()));
            self.wake_schedule = Some(schedule);
        }
    }

    fn with_source(activity: &Entity<WorkBars>, source: wakes::Source, nearest: BoxClient, cx: &mut Context<Self>) -> Self {
        let wake_source = source.clone();
        let wakes::Source { client, session, live, .. } = source;
        let sections = cx.new(|cx| Sections::new(nearest, live, cx));
        let finished_search = cx.new(|cx| TextField::new(cx).bare().placeholder("Filter finished sessions…"));
        let finished_search_sub = cx.subscribe(&finished_search, |this: &mut ActivityCard, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed = event {
                this.finished_limit = FINISHED_PAGE_SIZE;
                cx.notify();
            }
        });
        let mut card = Self {
            client: client.clone(),
            session,
            live,
            activity: activity.downgrade(),
            focus: cx.focus_handle(),
            drilldown: None,
            finished_filter: FinishedFilter::All,
            finished_limit: FINISHED_PAGE_SIZE,
            finished_search,
            _finished_search_sub: finished_search_sub,
            outputs: None,
            output_pictures: None,
            outputs_failed: false,
            thumbnails: HashMap::new(),
            thumb_requests: Vec::new(),
            strip_width: Default::default(),
            card_width: Default::default(),
            reading_thumbs: Vec::new(),
            preview: None,
            reading: None,
            more: None,
            loaded_pages: 1,
            picture_pages: 1,
            picture_more: None,
            summarize_menu: PopoverMenuHandle::default(),
            _wake_read: None,
            wake_schedule: None,
            wake_source,
            _activity_subscription: cx.observe(activity, |this: &mut ActivityCard, activity, cx| {
                // (Kept for its conversation while another's shows: it reads nothing meanwhile.)
                if this.paused {
                    return;
                }
                this.wake_source = activity.read(cx).wake_source();
                cx.notify();
            }),
            _outputs: None,
            _output_pictures: None,
            side: None,
            side_heard: false,
            _side: None,
            subagents: None,
            subagents_heard: false,
            _subagents: None,
            // (A section shown starts what it follows, its context read; one hidden stops.)
            _sections: cx.observe(&sections, |this: &mut ActivityCard, _, cx| {
                this.follow_shown(cx);
                if this.shows(Section::Context, cx) {
                    this.activity.update(cx, |bars, cx| if !bars.context_heard { bars.read_context(cx) }).ok();
                }
                cx.notify();
            }),
            sections,
            customizing: false,
            paused: false,
            _conversation: None,
            #[cfg(feature = "stand-in")]
            held_loading: false,
            pointed: None,
        };
        // (Its conversation's pictures, drawn again as they change, while the column is there.)
        card._conversation = activity.read(cx).conversation.as_ref().and_then(WeakEntity::upgrade).map(|view| cx.observe(&view, |_, _, cx| cx.notify()));
        card.follow_shown(cx);
        card
    }

    /// Every section has what its box said (or that it couldn't say): until then the popover
    /// shows it loading, so nothing moves as each arrives.
    fn loaded(&self, bars: &WorkBars, cx: &App) -> bool {
        #[cfg(feature = "stand-in")]
        if self.held_loading {
            return false;
        }
        bars.heard()
            && (bars.context_heard || bars.context_reads == 0)
            && (!self.shows(Section::Outputs, cx) || self.outputs.is_some() || self.outputs_failed)
            && (self._side.is_none() || self.side_heard)
            && (self._subagents.is_none() || self.subagents_heard)
            && self.wake_schedule.as_ref().is_none_or(|schedule| schedule.read(cx).is_read())
            && self.sections.read(cx).heard()
    }

    /// Whether it shows `section`, as chosen.
    fn shows(&self, section: Section, cx: &App) -> bool {
        self.sections.read(cx).shows(section, cx)
    }

    /// The conversation's side chats, the latest first as its box lists them, each opening its tab
    /// in the side panel (as Codex's: a chat bubble and its title; "Answering…" while it is).
    fn side_chats(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let threads = &self.side.as_ref().filter(|side| !side.threads.is_empty())?.threads;
        let c = cx.theme().colors.clone();
        let mut rows: Vec<AnyElement> = threads.iter().take(INLINE_ROWS).map(|thread| self.side_chat_row(thread, cx)).collect();
        rows.extend(self.show_all_row(Listed::SideChats, threads.len(), cx));
        let count = div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(threads.len().to_string()).into_any_element();
        Some(self.section(bars, Section::SideChats, Some(count), None, rows, cx))
    }

    /// A side chat's row, opening its tab in the side panel.
    fn side_chat_row(&self, thread: &kuvo_box::side_chats::SideThread, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = thread.id.clone();
        let mut row = TextRow::truncated(format!("activity-side-chat-{id}"), thread.title.clone())
            .debug_selector(format!("activity-side-chat-{id}"))
            .leading(slot(Icon::new(IconName::Message).size(IconSize::Nav).color(c.icon)));
        if thread.answering {
            row = row.trailing(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Answering…"));
        }
        popover_row(row, cx).on_click(cx.listener(move |this, _, window, cx| {
            this.open_in_panel(crate::panel::Arrival::SideChat(id.clone()), window, cx);
        })).into_any_element()
    }

    /// "Show all 216" under a section's first few rows, opening all of them in a list of their
    /// own; none where it shows them all.
    fn show_all_row(&self, listed: Listed, count: usize, cx: &Context<Self>) -> Option<AnyElement> {
        if count <= INLINE_ROWS {
            return None;
        }
        let c = cx.theme().colors.clone();
        let hover = c.hover;
        let selector = format!("activity-show-all-{}", listed.slug());
        Some(div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex_none()
            .h(ROW_HEIGHT)
            .px(space::S2)
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .focus_visible(move |d| d.bg(hover).border_1().border_color(c.accent))
            .flex()
            .items_center()
            .justify_between()
            .text_ui(TypeSize::Small)
            .text_color(c.text_faint)
            .child(format!("Show all {count}"))
            .child(Icon::new(IconName::ChevronRight).size(IconSize::XSmall).color(c.text_faint))
            .on_click(cx.listener(move |this, _, window, cx| this.show_all(listed, window, cx)))
            .into_any_element())
    }

    fn show_all(&mut self, listed: Listed, window: &mut Window, cx: &mut Context<Self>) {
        self.drilldown = Some(Drilldown::All(listed));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Whether its headings have room for their longer words, as wide as it was last drawn.
    fn roomy(&self) -> bool {
        let width = self.card_width.get();
        width <= px(0.) || width >= CARD_ROOMY
    }

    /// A heading's counts, what waits on you first in the attention colour; the working count
    /// gives way as room runs out, never the waiting one.
    fn counts_meta(&self, selector: &str, working: usize, asking: usize, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (waiting, working) = counts_words(working, asking, self.roomy());
        let words = format!("{}{}", waiting.as_deref().unwrap_or(""), working.as_deref().unwrap_or(""));
        let (all, waiting_selector, working_selector) = (format!("{selector}-{words}"), format!("{selector}-waiting"), format!("{selector}-working"));
        div().debug_selector(move || all).w_full().min_w_0().flex().overflow_hidden()
            .text_ui(TypeSize::Caption).text_color(c.text_faint)
            .children(waiting.map(|words| div().debug_selector(move || waiting_selector).flex_none().text_color(c.warning_text).child(words)))
            .children(working.map(|words| div().debug_selector(move || working_selector).min_w_0().truncate().child(words)))
            .into_any_element()
    }

    /// Its subagents in one row, as Codex's: their marks and how many work, wait on you and are
    /// done ("2 working · 6 done"), opening the side panel's Subagents tab. As its box lists them;
    /// a box from before lists only those at work.
    fn subagents(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut marks: Vec<Option<String>> = Vec::new();
        let (working, asking, done) = if let Some(list) = &self.subagents {
            for provider in list.active.iter().map(|row| &row.provider).chain(list.done.iter().map(|row| &row.provider)) {
                marks.push(provider.clone());
            }
            let asking = list.active.iter().filter(|row| row.asking).count();
            (list.active.len() - asking, asking, list.done.len())
        } else {
            let rows = &bars.subagent_rows;
            for row in rows.iter() {
                marks.push(row.provider.clone());
            }
            let asking = rows.iter().filter(|row| row.state == WorkState::Asking).count();
            (rows.len() - asking, asking, 0)
        };
        if working + asking + done == 0 {
            return None;
        }
        // Each mark once, in the order they're listed (the newest at work first).
        let mut seen = HashSet::new();
        let marks: Vec<Option<String>> = marks.into_iter().filter(|mark| seen.insert(mark.clone())).take(SUBAGENT_MARKS).collect();
        // (What works and waits is said in its heading; its row says how many are done, or, with
        // none done yet, the same words.)
        let (waiting_words, working_words) = counts_words(working, asking, self.roomy());
        let (label, attention) = if done > 0 {
            (format!("{done} done"), None)
        } else {
            let waiting_words = waiting_words.unwrap_or_default();
            let attention = (!waiting_words.is_empty()).then(|| 0..waiting_words.len());
            (format!("{waiting_words}{}", working_words.unwrap_or_default()), attention)
        };
        let icons = div().flex().flex_none().items_center().gap(px(2.)).children(marks.into_iter().map(|mark| {
            let (selector, face) = match mark.as_deref().and_then(session_mark) {
                Some((service, path, color)) => (format!("activity-subagents-mark-{service}"), Mark::new(path).size(px(14.)).color(color.unwrap_or(c.text)).into_any_element()),
                None => ("activity-subagents-mark-unknown".to_owned(), Icon::new(IconName::Bot).size(IconSize::Nav).color(c.icon).into_any_element()),
            };
            div().debug_selector(move || selector).flex().flex_none().items_center().justify_center().size(px(20.)).child(face)
        }));
        let hover = c.hover;
        let row = div()
            .id("activity-subagents-row")
            .debug_selector(|| "activity-subagents-row".into())
            .w_full()
            .min_w_0()
            .h(px(30.))
            .px(space::S2)
            .flex()
            .items_center()
            .gap(space::S2)
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |d| d.bg(hover))
            .focus_visible(|d| d.bg(hover).border_1().border_color(c.accent))
            .tooltip(|_, cx| Tooltip::new("Open Subagents in the side panel").build(cx))
            .child(icons)
            .child({
                let selector = format!("activity-subagents-label-{label}");
                div().debug_selector(move || selector).flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text)
                    .child(kuvo_ui::small::status_words(label, attention, cx))
            })
            .child(Icon::new(IconName::ChevronRight).size(IconSize::XSmall).color(c.text_faint))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_in_panel(crate::panel::Arrival::Subagents(None), window, cx);
            }))
            .into_any_element();
        let meta = (working + asking > 0).then(|| self.counts_meta("activity-subagents-words", working, asking, cx));
        Some(self.section(bars, Section::Subagents, meta, None, vec![row], cx))
    }

    fn show_outputs_kind(&mut self, kind: OutputKind, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(activity) = self.activity.upgrade() {
            let bars = activity.read(cx);
            let (client, live) = (bars.client.clone(), bars.live);
            self.show_outputs_kind_with(kind, client, live, window, cx);
        } else {
            self.drilldown = Some(Drilldown::Outputs(kind));
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn show_outputs_kind_with(
        &mut self,
        kind: OutputKind,
        client: BoxClient,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drilldown = Some(Drilldown::Outputs(kind));
        window.focus(&self.focus, cx);
        if kind == OutputKind::Images {
            self.read_thumbnails(client, live, cx);
        }
        cx.notify();
    }

    fn show_finished_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drilldown = Some(Drilldown::FinishedSessions);
        self.finished_filter = FinishedFilter::All;
        self.finished_limit = FINISHED_PAGE_SIZE;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn thumb_budget(&self) -> usize {
        if matches!(self.drilldown, Some(Drilldown::Outputs(OutputKind::Images))) {
            GRID_THUMB_LIMIT
        } else {
            STRIP_IMAGES
        }
    }

    fn read_thumbnails(&mut self, client: BoxClient, live: bool, cx: &mut Context<Self>) {
        let Some(page) = self.output_pictures.as_ref().or(self.outputs.as_ref()) else { return };
        let limit = self.thumb_budget();
        let visible_ids: HashSet<&str> = page
            .artifacts
            .iter()
            .filter(|a| output_kind(a) == OutputKind::Images)
            .take(limit)
            .map(|a| a.id.as_str())
            .collect();
        self.thumbnails.retain(|id, _| visible_ids.contains(id.as_str()));

        let pending: Vec<_> = page.artifacts.iter().filter(|a| output_kind(a) == OutputKind::Images).take(limit)
            .filter(|a| self.thumbnails.get(&a.id).is_none_or(|(version, img)| *version != a.latest || img.is_none()))
            .cloned().collect();
        let keys: Vec<_> = pending.iter().map(|a| (a.id.clone(), a.latest.clone())).collect();
        if keys.is_empty() {
            self.thumb_requests.clear();
            self.reading_thumbs.clear();
            return;
        }
        if self.thumb_requests == keys {
            return;
        }
        self.thumb_requests = keys;
        if !live {
            for artifact in pending {
                let (id, n, image) = read_thumbnail(&client, artifact);
                self.thumbnails.insert(id, (n, image));
            }
            self.thumb_requests.clear();
            return;
        }
        self.reading_thumbs = pending.into_iter().map(|artifact| {
            let client = client.clone();
            let task = cx.background_executor().spawn(async move { read_thumbnail(&client, artifact) });
            cx.spawn(async move |this, cx| {
                let (id, version, image) = task.await;
                this.update(cx, |this, cx| {
                    this.thumb_requests.retain(|(reading, _)| reading != &id);
                    this.thumbnails.insert(id, (version, image));
                    cx.notify();
                }).ok();
            })
        }).collect();
    }

    fn picture_page(&self) -> Option<&Outputs> {
        self.output_pictures.as_ref().or(self.outputs.as_ref())
    }

    fn take_output_pictures(&mut self, page: Outputs, client: BoxClient, cx: &mut Context<Self>) {
        if self.picture_pages == 1 {
            self.output_pictures = Some(page);
            self.read_thumbnails(client, self.live, cx);
            cx.notify();
            return;
        }
        let (session, pages) = (self.session.clone(), self.picture_pages);
        let fetch = client.clone();
        let task = cx.background_executor().spawn(async move {
            refresh_outputs(page, pages, |cursor| fetch.session_output_pictures(&session, Some(cursor)).ok_or(())?.map_err(|_| ()))
        });
        self.picture_more = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.picture_more = None;
                if let Ok(page) = result {
                    this.output_pictures = Some(page);
                    this.read_thumbnails(client, this.live, cx);
                }
                cx.notify();
            }).ok();
        }));
    }

    fn more_output_pictures(&mut self, cx: &mut Context<Self>) {
        if self.picture_more.is_some() { return; }
        let Some(before) = self.output_pictures.as_ref().and_then(|page| page.next.clone()) else { return };
        let (client, session) = (self.client.clone(), self.session.clone());
        let fetch = client.clone();
        self.picture_pages += 1;
        let task = cx.background_executor().spawn(async move { fetch.session_output_pictures(&session, Some(&before)) });
        self.picture_more = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.picture_more = None;
                match result {
                    Some(Ok(page)) => if let Some(pictures) = &mut this.output_pictures {
                        append_outputs(pictures, page);
                        this.read_thumbnails(client, this.live, cx);
                    },
                    _ => this.picture_pages -= 1,
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    fn take_outputs(&mut self, update: Followed<Outputs>, cx: &mut Context<Self>) {
        let Some(activity) = self.activity.upgrade() else { return };
        let bars = activity.read(cx);
        let (client, live) = (bars.client.clone(), bars.live);
        self.take_outputs_with(update, client, live, cx);
    }

    fn take_outputs_with(&mut self, update: Followed<Outputs>, client: BoxClient, live: bool, cx: &mut Context<Self>) {
        match update {
            Followed::Now(page) if self.loaded_pages > 1 => {
                let Some(activity) = self.activity.upgrade() else { return };
                let bars = activity.read(cx);
                let (session, pages) = (bars.session.clone(), self.loaded_pages);
                let fetch_client = client.clone();
                let task = cx.background_executor().spawn(async move {
                    refresh_outputs(page, pages, |cursor| fetch_client.session_outputs(&session, Some(cursor)))
                });
                self.more = Some(cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| {
                        this.more = None;
                        match result {
                            Ok(outputs) => {
                                this.outputs = Some(outputs);
                                this.outputs_failed = false;
                                this.read_thumbnails(client, live, cx);
                            }
                            Err(_) => this.outputs_failed = true,
                        }
                        cx.notify();
                    }).ok();
                }));
            }
            Followed::Now(page) => {
                self.outputs = Some(page);
                self.outputs_failed = false;
                self.read_thumbnails(client, live, cx);
            }
            Followed::Failed(_) => self.outputs_failed = true,
        }
        cx.notify();
    }

    fn more_outputs(&mut self, cx: &mut Context<Self>) {
        if self.more.is_some() { return; }
        let Some(before) = self.outputs.as_ref().and_then(|page| page.next.clone()) else { return };
        let Some(activity) = self.activity.upgrade() else { return };
        let bars = activity.read(cx);
        let (client, session, live) = (bars.client.clone(), bars.session.clone(), bars.live);
        let fetch_client = client.clone();
        self.loaded_pages += 1;
        let task = cx.background_executor().spawn(async move { fetch_client.session_outputs(&session, Some(&before)) });
        self.more = Some(cx.spawn(async move |this, cx| {
            let answer = task.await;
            this.update(cx, |this, cx| {
                this.more = None;
                match answer {
                    Ok(page) => if let Some(outputs) = &mut this.outputs {
                        append_outputs(outputs, page);
                        this.outputs_failed = false;
                        this.read_thumbnails(client, live, cx);
                    },
                    Err(_) => { this.loaded_pages -= 1; this.outputs_failed = true; }
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    fn open_image_output(&mut self, artifact_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(activity) = self.activity.upgrade() else { return };
        let bars = activity.read(cx);
        let client = bars.client.clone();
        let return_focus = bars.trigger_focus.clone();
        let here = client.here();
        let page = if matches!(self.drilldown, Some(Drilldown::Outputs(kind)) if kind != OutputKind::Images) {
            self.outputs.as_ref()
        } else {
            self.picture_page()
        };
        let images: Vec<Artifact> = page
            .map(|page| page.artifacts.iter().filter(|a| output_kind(a) == OutputKind::Images).cloned().collect())
            .unwrap_or_default();
        if images.is_empty() {
            return;
        }
        let active = images.iter().position(|a| a.id == artifact_id).unwrap_or(0);
        let items: Vec<crate::image_viewer::ViewerItem> = images
            .into_iter()
            .map(|artifact| {
                let id = artifact.id.clone();
                let name = artifact.name.clone();
                let local_path = (here && artifact.gone.is_none() && !artifact.path.is_empty())
                    .then(|| std::path::PathBuf::from(&artifact.path));
                let load_client = client.clone();
                let loader: std::sync::Arc<dyn Fn() -> crate::pictures::Read + Send + Sync> =
                    std::sync::Arc::new(move || {
                        match load_client.artifact_bytes(&artifact) {
                            Ok(bytes) => crate::pictures::shown(bytes),
                            Err(kuvo_box::Error::NotFound) => crate::pictures::Read::Missing,
                            Err(kuvo_box::Error::Refused(refusal)) if matches!(refusal.status, 404 | 410) => {
                                crate::pictures::Read::Missing
                            }
                            Err(_) => crate::pictures::Read::Failed {
                                why: "Couldn’t load this image.".into(),
                                again: true,
                            },
                        }
                    });
                crate::image_viewer::ViewerItem {
                    id,
                    name,
                    caption: None,
                    source_tag: "Outputs".into(),
                    local_path,
                    read: crate::pictures::Read::Reading,
                    loader: Some(loader),
                }
            })
            .collect();
        crate::image_viewer::open(
            crate::image_viewer::OpenRequest {
                items,
                active,
                return_focus: Some(return_focus),
                on_change: None,
            },
            window,
            cx,
        );
    }

    fn open_output(&mut self, artifact: &Artifact, window: &mut Window, cx: &mut Context<Self>) {
        if output_kind(artifact) == OutputKind::Images {
            self.open_image_output(&artifact.id, window, cx);
            return;
        }
        let Some(activity) = self.activity.upgrade() else { return };
        let client = activity.read(cx).client.clone();
        let artifact = artifact.clone();
        window.focus(&self.focus, cx);
        self.preview = Some((artifact.name.clone(), Preview::Loading));
        let task = cx.background_executor().spawn(async move { read_preview(&client, &artifact) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let preview = task.await;
            this.update(cx, |this, cx| {
                if let Some((_, shown)) = &mut this.preview {
                    *shown = preview;
                    cx.notify();
                }
            }).ok();
        }));
        cx.notify();
    }

    /// Whether its column is on screen: hidden, it follows nothing (shown again, what its sections
    /// need is followed again), and its conversation's button says which.
    pub fn set_shown(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.paused != !on {
            self.paused = !on;
            if on {
                if let Some(activity) = self.activity.upgrade() {
                    self.wake_source = activity.read(cx).wake_source();
                }
                self.follow_shown(cx);
            } else {
                self._outputs = None;
                self._output_pictures = None;
                self._side = None;
                self._subagents = None;
                self.wake_schedule = None;
                self._wake_read = None;
            }
        }
        self.activity.update(cx, |bars, cx| bars.set_shown(on, cx)).ok();
    }

    /// Back to its sections from a row opened in it, Customize, or a list of all (Escape).
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.preview.take().is_none() && !std::mem::take(&mut self.customizing) {
            self.drilldown = None;
        }
        cx.notify();
    }

    /// How full its context is, as its box says: used of its model's window (from 0 before a
    /// measurement), with a mark where it's summarized by itself and, under it, that point to pick
    /// (the box's setting, for every conversation); near it, in the warning colour. None where its
    /// box says neither.
    fn context_strip(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let context = bars.context;
        let summarize = bars.summarize.clone();
        if context.is_none() && summarize.is_none() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let near = context.as_ref().is_some_and(context_near);
        let figures = context.as_ref().map(|context| {
            let words = context_words(context);
            let selector = format!("activity-context-words-{words}");
            div()
                .debug_selector(move || selector)
                .text_ui(TypeSize::Caption)
                .text_color(if near { c.warning_text } else { c.text_faint })
                .child(words)
        });
        // (A quiet title, as every section's, and how full it is at the right.)
        let top = div().h(px(24.)).min_w_0().flex().items_center().justify_between().gap(space::S1_5)
            .child(div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(Section::Context.title()))
            .children(figures);
        // (Where the box doesn't offer the point to pick, near it says so on a line of its own.)
        let note = context.and_then(|context| context.summarize_at).filter(|_| near && summarize.is_none()).map(|at| {
            div().debug_selector(|| "activity-context-near".into()).text_ui(TypeSize::Caption).text_color(c.warning_text)
                .child(format!("Summarizes at {}", short_tokens(at)))
        });
        let picker = summarize.map(|summarize| self.summarize_row(summarize, near, cx));
        Some(div()
            .debug_selector(|| "activity-context".into())
            .px(space::S2)
            .pb(space::S1)
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(top)
            .children(context.as_ref().and_then(|context| context_bar(context, cx)))
            .children(note)
            .children(picker)
            .children(bars.summarize_failure.clone().map(|why| kuvo_ui::Notice::said("activity-summarize-failure", kuvo_ui::Tone::Warning, why)))
            .into_any_element())
    }

    /// "Summarize at", and the point in use, which opens the choices: the box's setting for
    /// every conversation, as Settings › Conversations has it.
    fn summarize_row(&self, summarize: Summarize, near: bool, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let open = self.summarize_menu.is_open();
        let current = summarize.current().map(|choice| choice.title.clone()).unwrap_or_else(|| summarize.value.clone());
        let selector = format!("activity-summarize-at-{current}");
        let trigger = div()
            .id("activity-summarize")
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S0_5)
            .px(space::S1_5)
            .h(px(20.))
            .rounded(px(5.))
            .cursor_pointer()
            .when(open, |d| d.bg(c.hover))
            .hover(|d| d.bg(c.hover))
            .text_color(if near { c.warning_text } else { c.text })
            .child(current)
            .child(Icon::new(IconName::ChevronDown).size(IconSize::XSmall).color(if near { c.warning } else { c.text_muted }));
        let label = summarize.label.clone();
        let activity = self.activity.clone();
        let menu = PopoverMenu::new("activity-summarize-menu", trigger, move |_, cx| summarize_menu(summarize.clone(), activity.clone(), cx))
        .with_handle(self.summarize_menu.clone())
        .align_right();
        div()
            .when(near, |d| d.debug_selector(|| "activity-context-near".into()))
            .flex()
            .items_center()
            .justify_between()
            .text_ui(TypeSize::Caption)
            .text_color(if near { c.warning_text } else { c.text_muted })
            .child(label)
            .child(menu)
            .into_any_element()
    }

    fn outputs(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let artifacts = self.outputs.as_ref().map(|page| page.artifacts.as_slice()).unwrap_or(&[]);
        let has_next = self.outputs.as_ref().is_some_and(|page| page.next.is_some());

        if self.outputs_failed && artifacts.is_empty() {
            let note = div()
                .px(space::S2)
                .py(space::S1)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_muted)
                .child("Couldn’t read outputs. They show again once its computer answers.")
                .into_any_element();
            return Some(self.section(bars, Section::Outputs, None, None, vec![note], cx));
        }

        // Never render an "Outputs" heading over an empty body. (A computer that didn't answer, or
        // runs an older Kuvo, adds nothing here: its outputs show once it answers.)
        if artifacts.is_empty() {
            return None;
        }

        let picture_artifacts = self.output_pictures.as_ref().map_or(artifacts, |page| page.artifacts.as_slice());
        let images: Vec<&Artifact> = picture_artifacts.iter().filter(|a| output_kind(a) == OutputKind::Images).collect();
        let files: Vec<&Artifact> = artifacts.iter().filter(|a| output_kind(a) != OutputKind::Images).collect();
        let hidden_files = &files[RECENT_FILES.min(files.len())..];
        let hidden_docs = hidden_files.iter().filter(|a| output_kind(a) == OutputKind::Docs).count();
        let hidden_data = hidden_files.iter().filter(|a| output_kind(a) == OutputKind::Data).count();
        let hidden_code = hidden_files.iter().filter(|a| output_kind(a) == OutputKind::Code).count();
        let has_hidden_files = hidden_docs + hidden_data + hidden_code > 0;

        // (How many there are in all, as the box counts them: never the page read, which stops at a
        // page's size; none where the box doesn't say.)
        let count = self.outputs.as_ref().and_then(|page| page.total).map(|total| div().debug_selector(move || format!("activity-outputs-count-{total}")).text_ui(TypeSize::Caption).text_color(c.text_faint).child(total.to_string()).into_any_element());

        // Its latest pictures in one row, as many as the card's width holds: those past the row's
        // end wrap onto a second row that's never shown.
        // (As many as the row held when it was last drawn: 3 until it's measured.)
        let width = self.strip_width.get();
        let gap = space::S1_5;
        let fits = if width > px(0.) { (((width + gap) / (px(TILE.0) + gap)).floor() as usize).clamp(1, STRIP_IMAGES) } else { STRIP_FITS_NARROWEST };
        let visible_images: Vec<&Artifact> = images.iter().take(fits).copied().collect();
        // ("View all" only where there's more than the card shows: more pictures than its row
        // holds, more files, or another page.)
        let can_see_all = images.len() > fits || has_hidden_files || has_next;
        // How many pictures there are past the row's: the box's count of all of them less those shown,
        // said on the last; no number where the box doesn't count them.
        let picture_total = self.output_pictures.as_ref().and_then(|page| page.image_total.or(page.total)).or_else(|| self.outputs.as_ref().and_then(|page| page.image_total));
        let more_images = picture_total.map(|total| total.saturating_sub(visible_images.len())).filter(|more| *more > 0);
        let last = visible_images.len().saturating_sub(1);
        let measured = self.strip_width.clone();
        let media_strip = (!visible_images.is_empty()).then(|| {
            div()
                .debug_selector(|| "activity-media-strip".into())
                .relative()
                // (As wide as the card, never its tiles: it says how many fit.)
                .min_w_0()
                .mx(space::S2)
                .mt(space::S1)
                .mb(space::S1_5)
                .h(px(TILE.1))
                .overflow_hidden()
                .flex()
                .flex_nowrap()
                .gap(gap)
                .child(gpui::canvas(
                    {
                        let measured = measured.clone();
                        move |bounds, window, cx| {
                            // (Drawn again once this frame's drawn: a refresh while it's drawn does nothing.)
                            if measured.replace(bounds.size.width) != bounds.size.width {
                                window.defer(cx, |window, _| window.refresh());
                            }
                        }
                    },
                    |_, _, _, _| {},
                ).absolute().size_full())
                .children(visible_images.into_iter().enumerate().map(|(at, artifact)| {
                    let selector = format!("activity-output-{}", artifact.id);
                    let full_name = artifact.name.clone();
                    let thumb = self.thumbnails.get(&artifact.id).and_then(|(_, img)| img.clone());
                    let clicked = artifact.clone();
                    let says_more = more_images.filter(|_| at == last);
                    let tile = tile(selector, thumb, cx)
                        .relative()
                        .tooltip(move |_, cx| Tooltip::new(full_name.clone()).build(cx))
                        .children(says_more.map(|more| {
                            let selector = format!("activity-pictures-more-{more}");
                            div()
                                .debug_selector(move || selector)
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .bg(c.element_raised.opacity(0.86))
                                .text_ui(TypeSize::Caption)
                                .text_color(c.text)
                                .child(div().medium().child(format!("+{more}")))
                                .child(div().text_color(c.text_muted).child("more"))
                        }));
                    // (The last, saying more: it opens all of them.)
                    if says_more.is_some() {
                        tile.on_click(cx.listener(|this, _, window, cx| this.show_outputs_kind(OutputKind::Images, window, cx)))
                    } else {
                        tile.on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
                    }
                }))
        });

        // "View all", a muted row saying what else there is ("41 more docs · 96 code").
        let mut rest: Vec<String> = [(hidden_docs, "doc", "docs"), (hidden_data, "data", "data"), (hidden_code, "code", "code")]
            .into_iter()
            .filter(|(n, _, _)| *n > 0)
            .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
            .collect();
        if let Some(first) = rest.first_mut() {
            *first = first.replacen(' ', " more ", 1);
        }
        let view_all = can_see_all.then(|| {
            // ("View all" whole; what else there is at the row's end, giving way in a narrow card.)
            let hover = c.hover;
            div()
                .id("activity-see-all-outputs")
                .debug_selector(|| "activity-see-all-outputs".into())
                .w_full()
                .min_w_0()
                .flex_none()
                .h(ROW_HEIGHT)
                .px(space::S2)
                .flex()
                .items_center()
                .gap(space::S2)
                .overflow_hidden()
                .rounded(radius::NAV)
                .tab_index(0)
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .focus_visible(move |d| d.bg(hover).border_1().border_color(c.accent))
                .text_ui(TypeSize::Small)
                .text_color(c.text_faint)
                .child(slot(Icon::new(IconName::List).size(IconSize::Nav).color(c.text_faint)))
                .child(div().flex_none().child("View all"))
                .children((!rest.is_empty()).then(|| div().flex_1().min_w_0().truncate().text_right().text_ui(TypeSize::Caption).child(rest.join(" · "))))
                .on_click(cx.listener(|this, _, window, cx| this.show_outputs_kind(OutputKind::All, window, cx)))
                .into_any_element()
        });

        let folders = telling_folders(artifacts);
        let body = media_strip.map(IntoElement::into_any_element).into_iter()
            .chain(files.iter().take(RECENT_FILES).map(|artifact| self.file_row(artifact, &folders, cx).into_any_element()))
            .chain(view_all)
            .collect();
        Some(self.section(bars, Section::Outputs, count, None, body, cx))
    }

    /// One of the card's sections: a quiet title with what's in it said once beside it (`meta`,
    /// faint), `trailing` at its end. A click on the title folds it away and back (a chevron shows
    /// as you point at it); folded, only the title stays, its words still saying what's under it.
    /// Kept as the user left it.
    fn section(
        &self,
        bars: &WorkBars,
        section: Section,
        meta: Option<AnyElement>,
        trailing: Option<AnyElement>,
        body: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (key, title) = (section.id(), section.title());
        let collapsed = bars.is_folded(Fold::Section(section), cx);
        let fold_id = format!("activity-fold-{key}");
        let fold_selector = fold_id.clone();
        let header_selector = format!("activity-{key}-header");
        let selector = format!("activity-{key}");
        let group: SharedString = format!("activity-fold-{key}-group").into();
        let toggle = div()
            .id(SharedString::from(fold_id))
            .debug_selector(move || fold_selector)
            .group(group.clone())
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(space::S1_5)
            .pl(space::S2)
            // (Room for its chevron at its end, so it covers no words.)
            .pr(px(18.))
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(|d| d.bg(c.hover))
            .focus_visible(|d| d.bg(c.hover).border_1().border_color(c.accent))
            .tooltip(move |_, cx| Tooltip::new(if collapsed { format!("Show {title}") } else { format!("Hide {title}") }).build(cx))
            .child(div().debug_selector(move || format!("activity-{key}-title-{title}")).flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(title))
            .children(meta.map(|meta| div().min_w_0().truncate().child(meta)))
            // (Over the heading's end, taking none of its room: its words have all of it.)
            .child(
                div().absolute().top_0().bottom_0().right(px(4.)).flex().items_center()
                    .invisible().group_hover(group, |d| d.visible()).when(collapsed, |d| d.visible()).child(
                    Icon::new(if collapsed { IconName::ChevronRight } else { IconName::ChevronDown })
                        .size(IconSize::XSmall)
                        .color(c.text_faint),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.activity.update(cx, |bars, cx| bars.fold(Fold::Section(section), cx)).ok();
                cx.notify();
            }));
        div()
            .debug_selector(move || selector)
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.))
            .child(
                div()
                    .debug_selector(move || header_selector)
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .child(toggle)
                    .children(trailing.map(|trailing| div().flex_none().child(trailing))),
            )
            .when(!collapsed, |d| d.children(body))
            .into_any_element()
    }

    /// A file it made, opening its preview: its name, and its folder beside it where another
    /// listed has the same name (two `fleet.rs`, one in `src`, one in `tests`).
    fn file_row(&self, artifact: &Artifact, folders: &HashMap<String, String>, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        let c = cx.theme().colors.clone();
        let selector = format!("activity-output-{}", artifact.id);
        let clicked = artifact.clone();
        let mut row = TextRow::truncated(selector.clone(), middle_trim(&artifact.name, 34))
            .debug_selector(selector)
            .leading(slot(Icon::new(output_icon(artifact)).size(IconSize::Nav).color(c.icon)))
            .trailing(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(ext_tag(&artifact.name)));
        if let Some(folder) = folders.get(&artifact.id) {
            row = row.secondary(folder.clone(), false, Some(c.text_faint)).secondary_size(TypeSize::Caption);
        }
        popover_row(row, cx).on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
    }

    fn all_outputs_view(&self, active_kind: OutputKind, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let artifacts = self.outputs.as_ref().map(|page| page.artifacts.as_slice()).unwrap_or(&[]);
        let folders = telling_folders(artifacts);
        let picture_artifacts = self.picture_page().map(|page| page.artifacts.as_slice()).unwrap_or(&[]);
        let has_next = if active_kind == OutputKind::Images {
            self.picture_page().is_some_and(|page| page.next.is_some())
        } else {
            self.outputs.as_ref().is_some_and(|page| page.next.is_some())
        };
        // (How many of a kind there are: the box's count of all of them where it gives one; the
        // pages read where they are all there is; else none, never a page's length as the count.)
        let (outputs_page, pictures_page) = (self.outputs.as_ref(), self.picture_page());
        let count_of = |k: OutputKind| -> Option<usize> {
            let (loaded, said, counted, more) = match k {
                OutputKind::All => (artifacts.len(), outputs_page.and_then(|page| page.total), outputs_page.is_some_and(|page| page.total.is_some()), outputs_page.is_some_and(|page| page.next.is_some())),
                OutputKind::Images => (
                    picture_artifacts.iter().filter(|a| output_kind(a) == k).count(),
                    pictures_page.and_then(|page| if self.output_pictures.is_some() { page.image_total.or(page.total) } else { page.image_total }),
                    pictures_page.is_some_and(|page| page.total.is_some()),
                    pictures_page.is_some_and(|page| page.next.is_some()),
                ),
                other => (artifacts.iter().filter(|a| output_kind(a) == other).count(), None, outputs_page.is_some_and(|page| page.total.is_some()), outputs_page.is_some_and(|page| page.next.is_some())),
            };
            // (Only where the box counted: a kind it doesn't count is the pages read, once they're all
            // there is; an older box that doesn't count says no number.)
            said.or((counted && !more).then_some(loaded))
        };

        let filtered: Vec<&Artifact> = match active_kind {
            OutputKind::All => artifacts.iter().collect(),
            OutputKind::Images => picture_artifacts.iter().filter(|a| output_kind(a) == active_kind).collect(),
            other => artifacts.iter().filter(|a| output_kind(a) == other).collect(),
        };

        let tabs = segmented(
            [OutputKind::All, OutputKind::Images, OutputKind::Docs, OutputKind::Data, OutputKind::Code]
                .into_iter()
                .filter(|&k| k == OutputKind::All || k == active_kind || count_of(k).is_none_or(|n| n > 0))
                .map(|kind| (format!("activity-outputs-tab-{}", kind.slug()), kind.label(), count_of(kind), kind))
                .collect(),
            active_kind,
            |this, kind, window, cx| this.show_outputs_kind(kind, window, cx),
            cx,
        );

        let body: AnyElement = if active_kind == OutputKind::Images {
            let names: Vec<&str> = filtered.iter().map(|a| a.name.as_str()).collect();
            let captions = strip_captions(&names);
            let grid_items: Vec<(&Artifact, String)> = filtered.iter().copied().zip(captions).collect();
            div()
                .id("activity-images-grid")
                .debug_selector(|| "activity-images-grid".into())
                .w_full()
                .min_w_0()
                .border_t_1()
                .border_color(c.border_strong)
                .pt(space::S2)
                .flex()
                .flex_col()
                .gap(space::S2)
                .when(grid_items.is_empty(), |d| {
                    d.child(div().px(space::S2).py(space::S3).text_ui(TypeSize::Caption).text_color(c.text_muted).child("No images yet."))
                })
                .children(grid_items.chunks(3).map(|chunk| {
                    div()
                        .w_full()
                        .flex()
                        .gap(space::S2)
                        .children(chunk.iter().map(|(artifact, caption)| {
                            let selector = format!("activity-output-{}", artifact.id);
                            let full_name = artifact.name.clone();
                            let clicked = (*artifact).clone();
                            let preview = match self.thumbnails.get(&artifact.id).and_then(|(_, img)| img.as_ref()) {
                                Some(image) => gpui::img(image.clone())
                                    .size_full()
                                    .rounded(radius::NAV - px(1.))
                                    .object_fit(gpui::ObjectFit::Cover)
                                    .into_any_element(),
                                None => div()
                                    .size_full()
                                    .bg(c.sunken)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new(IconName::Image).size(IconSize::Medium).color(c.icon))
                                    .into_any_element(),
                            };
                            div()
                                .id(SharedString::from(selector.clone()))
                                .debug_selector(move || selector)
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .cursor_pointer()
                                .tooltip(move |_, cx| Tooltip::new(full_name.clone()).build(cx))
                                .on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(74.))
                                        .rounded(radius::NAV)
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(c.border)
                                        .child(preview),
                                )
                                .child({
                                    let selector = format!("activity-output-caption-{caption}");
                                    div()
                                        .debug_selector(move || selector)
                                        .text_ui(TypeSize::Caption)
                                        .text_color(c.text_muted)
                                        .truncate()
                                        .child(caption.clone())
                                })
                        }))
                        .children((chunk.len()..3).map(|_| div().flex_1().min_w_0()))
                }))
                .when(!grid_items.is_empty(), |d| {
                    d.child(
                        div()
                            .pt(space::S2)
                            .border_t_1()
                            .border_color(c.border_strong)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::S1_5)
                                    .text_ui(TypeSize::Caption)
                                    .text_color(c.text_faint)
                                    .child(Icon::new(IconName::ExpandEditor).size(IconSize::XSmall).color(c.text_faint))
                                    .child("Click any image to open full screen"),
                            )
                            .children(has_next.then(|| {
                                Button::new("activity-more-outputs", "Load more…")
                                    .ghost()
                                    .quiet()
                                    .size(ButtonSize::Small)
                                    .loading(self.more.is_some() || self.picture_more.is_some())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.output_pictures.is_some() { this.more_output_pictures(cx); }
                                        else { this.more_outputs(cx); }
                                    }))
                            })),
                    )
                })
                .into_any_element()
        } else {
            div()
                .id("activity-all-outputs-list")
                .w_full()
                .min_w_0()
                .border_t_1()
                .border_color(c.border_strong)
                .pt(space::S1_5)
                .flex()
                .flex_col()
                .when(filtered.is_empty(), |d| {
                    d.child(div().px(space::S2).py(space::S3).text_ui(TypeSize::Caption).text_color(c.text_muted).child("No files of this kind."))
                })
                .children(filtered.into_iter().map(|artifact| {
                    self.file_row(artifact, &folders, cx)
                }))
                .children(has_next.then(|| {
                    div().pt(space::S1).child(
                        Button::new("activity-more-outputs", "Load more…")
                            .ghost()
                            .quiet()
                            .size(ButtonSize::Small)
                            .loading(self.more.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.more_outputs(cx))),
                    )
                }))
                .into_any_element()
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::S2)
            .debug_selector(|| "activity-all-outputs".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S1)
                    .child(
                        Button::icon_only("activity-outputs-back", IconName::ChevronLeft, "Back to Activity")
                            .ghost()
                            .size(ButtonSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.drilldown = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Outputs"))
                    .children(count_of(active_kind).map(|n| {
                        div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(active_kind.count_label(n))
                    })),
            )
            .child(div().px(space::S1).child(tabs))
            .child(body)
            .into_any_element()
    }

    fn finished_sessions_view(&self, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let all_recent = &bars.recent_rows;
        let query = self.finished_search.read(cx).text().trim().to_ascii_lowercase();
        let failed_count = all_recent.iter().filter(|s| s.state == WorkState::Failed).count();
        let stopped_count = all_recent.iter().filter(|s| s.state == WorkState::Stopped).count();

        let filtered: Vec<&SessionRow> = all_recent
            .iter()
            .filter(|s| match self.finished_filter {
                FinishedFilter::All => true,
                FinishedFilter::Failed => s.state == WorkState::Failed,
                FinishedFilter::Stopped => s.state == WorkState::Stopped,
            })
            .filter(|s| query.is_empty() || s.title.to_ascii_lowercase().contains(&query))
            .collect();
        let shown_count = filtered.len().min(self.finished_limit);
        let has_more = filtered.len() > shown_count;

        let filter = segmented(
            vec![
                ("activity-finished-filter-all".into(), "All", Some(all_recent.len()), FinishedFilter::All),
                ("activity-finished-filter-failed".into(), "Failed", Some(failed_count), FinishedFilter::Failed),
                ("activity-finished-filter-stopped".into(), "Stopped", Some(stopped_count), FinishedFilter::Stopped),
            ],
            self.finished_filter,
            |this, filter, _, cx| {
                this.finished_filter = filter;
                this.finished_limit = FINISHED_PAGE_SIZE;
                cx.notify();
            },
            cx,
        );

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::S2)
            .debug_selector(|| "activity-finished-view".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S1)
                    .child(
                        Button::icon_only("activity-finished-back", IconName::ChevronLeft, "Back to Activity")
                            .ghost()
                            .size(ButtonSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.drilldown = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Finished sessions"))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(all_recent.len().to_string())),
            )
            .child(
                div()
                    .debug_selector(|| "activity-finished-search".into())
                    .h(px(30.))
                    .px(space::S2)
                    .rounded(radius::NAV)
                    .bg(c.sunken)
                    .border_1()
                    .border_color(c.border)
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .child(Icon::new(IconName::Search).size(IconSize::XSmall).color(c.text_faint))
                    .child(div().flex_1().min_w_0().child(self.finished_search.clone())),
            )
            .child(div().px(space::S1).child(filter))
            .child(
                div()
                    .id("activity-finished-list")
                    .w_full()
                    .min_w_0()
                    .pt(space::S1)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(filtered.is_empty(), |d| {
                        d.child(div().px(space::S2).py(space::S3).text_ui(TypeSize::Caption).text_color(c.text_muted).child("No matching sessions."))
                    })
                    .children(filtered.iter().take(shown_count).map(|session| self.session_row(bars, session, false, cx)))
                    .when(has_more, |d| {
                        d.child(
                            div()
                                .pt(space::S2)
                                .px(space::S2)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_ui(TypeSize::Caption)
                                .text_color(c.text_faint)
                                .child(format!("Showing {shown_count} of {}", filtered.len()))
                                .child(
                                    Button::new("activity-finished-more", "Show older…")
                                        .ghost()
                                        .quiet()
                                        .size(ButtonSize::Small)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.finished_limit += FINISHED_PAGE_SIZE;
                                            cx.notify();
                                        })),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Its agent's mark (a bot's face); at work, with a thin ring turning around it, the only
    /// sign on its row that it works (the section's title says how many do).
    /// A session's mark: its bot's face, else its provider's or coding agent's mark as its box
    /// says it, in a slot as wide as the card's other icons; nothing in the slot where the box
    /// says none. No spinner: the section says how many work (#5380).
    fn avatar(&self, bars: &WorkBars, session: &SessionRow, location: &str, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let bot = bars.bot_look.as_ref().and_then(|lookup| lookup(&session.id, cx));
        let size = px(20.);
        let (label, face) = if let Some((id, look)) = bot {
            (format!("bot-{id}"), Some(crate::bot_face::still_avatar(&id, &look, kuvo_ui::bot::State::Idle, size - px(4.))))
        } else if let Some((service, path, color)) = session.provider.as_deref().and_then(session_mark) {
            (service.to_owned(), Some(Mark::new(path).size(px(16.)).color(color.unwrap_or(c.text)).into_any_element()))
        } else {
            ("none".into(), None)
        };
        let selector = format!("activity-{location}-avatar-{}-{label}", session.id);
        div().debug_selector(move || selector)
            .flex().flex_none().items_center().justify_center().size(size)
            .children(face).into_any_element()
    }

    /// A session's row, opening its conversation (on its computer).
    fn session_row(&self, bars: &WorkBars, session: &SessionRow, active: bool, cx: &Context<Self>) -> AnyElement {
        let c = &cx.theme().colors;
        let avatar = self.avatar(bars, session, "row", cx);
        let id = session.id.clone();
        let stop = id.clone();
        let computer = session.computer.clone();
        let local = computer.is_none();
        // (Working and waiting say nothing on its row: its ring and its dot do, and the title how
        // many. How one ended badly still says so.)
        let status = match session.state {
            WorkState::Failed => Some(("Failed", c.danger)),
            WorkState::Stopped => Some(("Stopped", c.text_faint)),
            _ => None,
        };
        let mut row = TextRow::truncated(format!("activity-session-{id}"), session.title.clone())
            .debug_selector(format!("activity-session-{id}"))
            .leading(avatar);
        if session.state == WorkState::Asking {
            let selector = format!("activity-session-asking-{id}");
            row = row.trailing(div().debug_selector(move || selector).child(status_dot(c.warning)));
        }
        if let Some((status, color)) = status {
            row = row.trailing(div().debug_selector(move || format!("activity-session-status-{status}")).text_ui(TypeSize::Caption).text_color(color).child(status));
        }
        let hover = c.hover;
        let pointed = self.pointed.as_deref() == Some(id.as_str());
        let hovered = id.clone();
        // (One hover background for the row and its stop.)
        let line = format!("activity-session-{id}-hover");
        div().id(SharedString::from(line.clone())).debug_selector(move || line).w_full().min_w_0().h(px(30.)).flex().items_center().rounded(radius::NAV).hover(move |d| d.bg(hover)).when(pointed, |d| d.bg(hover))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                let was = this.pointed.clone();
                if *on {
                    this.pointed = Some(hovered.clone());
                } else if this.pointed.as_deref() == Some(hovered.as_str()) {
                    this.pointed = None;
                }
                if this.pointed != was {
                    cx.notify();
                }
            }))
            .child(
                unlit_row(row, cx)
                .flex_1()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.activity.update(cx, |bars, cx| bars.open(&id, computer.as_deref(), window, cx)).ok();
                })),
            )
            // (Its stop is at the row's end while you point at the row, its title giving way; there's
            // none otherwise, so the rows' details end on one line.)
            .children((active && local && pointed).then(|| {
                let selector = format!("activity-session-stop-{stop}");
                div().debug_selector(move || selector).flex().flex_none().items_center().pr(space::S1)
                    .child(
                        Button::icon_only(SharedString::from(format!("activity-stop-{stop}")), IconName::Stop, "Stop session").ghost().quiet()
                        .size(ButtonSize::Small).disabled(bars.stopping_all || bars.stopping.contains(&stop))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.activity.update(cx, |bars, cx| bars.stop_session(&stop, cx)).ok();
                        })),
                    )
            }))
            .into_any_element()
    }

    /// Shows `arrival` in the conversation's side panel.
    fn open_in_panel(&self, arrival: crate::panel::Arrival, window: &mut Window, cx: &mut App) {
        let opener = self.activity.upgrade().and_then(|bars| bars.read(cx).panel.clone());
        if let Some(opener) = opener {
            opener(arrival, window, cx);
        }
    }

    /// The sessions at work for it (those it started, a bot's), each opening its conversation, and
    /// a bot's finished ones behind a row of their own. Its subagents are counted apart.
    fn sessions(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let sessions = &bars.active_rows;
        let recent = &bars.recent_rows;
        if sessions.is_empty() && recent.is_empty() { return None; }
        let c = cx.theme().colors.clone();
        let asking = sessions.iter().filter(|row| row.state == WorkState::Asking).count();
        let working = sessions.len() - asking;
        let can_stop = bars.bot.is_some() && bars.work_fresh && !sessions.is_empty();

        // ("1 waiting for you · 3 working", said once here and on no row: what waits on you first,
        // in the attention colour, and its row an attention dot.)
        let meta = (!sessions.is_empty()).then(|| self.counts_meta("activity-sessions-words", working, asking, cx));
        let stop_all = can_stop.then(|| {
            Button::new("activity-stop-all", "Stop All")
                .ghost()
                .quiet()
                .size(ButtonSize::Small)
                .loading(bars.stopping_all)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.activity.update(cx, |bars, cx| bars.stop_all(cx)).ok();
                }))
                .into_any_element()
        });

        let finished_disclosure = (!recent.is_empty()).then(|| {
            let count = recent.len();
            let failed = recent.iter().filter(|s| s.state == WorkState::Failed).count();
            let label = format!("{count} finished");
            let hover = c.hover;
            div()
                .id("activity-finished-sessions")
                .debug_selector(|| "activity-finished-sessions".into())
                .h(px(30.))
                .px(space::S2)
                .rounded(radius::NAV)
                .tab_index(0)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .focus_visible(|d| d.bg(hover).border_1().border_color(c.accent))
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S2)
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .child(
                            div()
                                .debug_selector(|| "activity-finished-icon-check".into())
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(20.))
                                .child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.text_faint)),
                        )
                        .child(div().truncate().text_ui(TypeSize::Small).text_color(c.text_faint).child(label)),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when(failed > 0, |d| {
                            d.child(div().text_ui(TypeSize::Caption).text_color(c.danger).child(format!("{failed} failed")))
                        })
                        .child(Icon::new(IconName::ChevronRight).size(IconSize::XSmall).color(c.text_faint)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.show_finished_sessions(window, cx)))
                .into_any_element()
        });

        let mut body: Vec<AnyElement> = sessions.iter().take(INLINE_ROWS).map(|session| self.session_row(bars, session, true, cx)).collect();
        body.extend(self.show_all_row(Listed::Sessions, sessions.len(), cx));
        body.extend(finished_disclosure);
        Some(self.section(bars, Section::Sessions, meta, stop_all, body, cx))
    }

    /// What its agent runs now, in the foreground or left running (the box lists both): how many
    /// in its heading, the first few, and all of them behind "Show all".
    fn processes(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let commands = &bars.background.commands;
        if commands.is_empty() { return None; }
        let c = cx.theme().colors.clone();
        let now = bars.now.unwrap_or_else(crate::time::now_ms);
        let count = commands.len();
        let meta = div().debug_selector(move || format!("activity-processes-count-{count}")).text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("{count} running")).into_any_element();
        let mut rows: Vec<AnyElement> = commands.iter().take(INLINE_ROWS).map(|command| self.process_row(bars, command, now, cx)).collect();
        rows.extend(self.show_all_row(Listed::Processes, count, cx));
        Some(self.section(bars, Section::Processes, Some(meta), None, rows, cx))
    }

    /// A command's row, its middle giving way (its end tells it from the others), opening its
    /// output as it prints in its own tab in the side panel.
    fn process_row(&self, bars: &WorkBars, command: &kuvo_box::background::Command, now: f64, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = command.id.clone();
        let line = command.command.lines().next().unwrap_or("").to_owned();
        let mut row = TextRow::truncated(format!("activity-process-{id}"), line.clone())
            .debug_selector(format!("activity-process-{id}"))
            .mono(true)
            .body(command_words(&line))
            .leading(slot(Icon::new(IconName::Terminal).size(IconSize::Nav).color(c.icon)));
        if let Some(uptime) = format_uptime(command.started, now) {
            row = row.trailing(div().text_mono(TypeSize::Caption).text_color(c.text_faint).child(uptime));
        }
        let (session, opened) = (bars.session.clone(), command.clone());
        popover_row(row, cx).on_click(cx.listener(move |this, _, window, cx| {
            let arrival = crate::panel::Arrival::Process { session: session.clone(), command: opened.clone() };
            this.open_in_panel(arrival, window, cx);
        })).into_any_element()
    }

    /// How many rows `listed` has (none: the card shows its sections again).
    fn listed_count(&self, listed: Listed, bars: &WorkBars) -> usize {
        match listed {
            Listed::Sessions => bars.active_rows.len(),
            Listed::SideChats => self.side.as_ref().map_or(0, |side| side.threads.len()),
            Listed::Processes => bars.background.commands.len(),
        }
    }

    /// All of a section's rows in a list of their own, drawn as they scroll into view: back, its
    /// title and how many.
    fn all_view(&self, listed: Listed, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let count = self.listed_count(listed, bars);
        let rows = gpui::uniform_list(SharedString::from(format!("activity-all-{}-list", listed.slug())), count, cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
            let Some(bars) = this.activity.upgrade() else { return Vec::new() };
            let bars = bars.read(cx);
            match listed {
                Listed::Sessions => bars.active_rows.get(range).unwrap_or(&[]).iter().map(|row| this.session_row(bars, row, true, cx)).collect(),
                Listed::SideChats => this.side.as_ref().and_then(|side| side.threads.get(range)).unwrap_or(&[]).iter().map(|thread| this.side_chat_row(thread, cx)).collect(),
                Listed::Processes => {
                    let now = bars.now.unwrap_or_else(crate::time::now_ms);
                    bars.background.commands.get(range).unwrap_or(&[]).iter().map(|command| this.process_row(bars, command, now, cx)).collect()
                }
            }
        }))
            .debug_selector(|| "activity-all-list".into())
            .w_full()
            .min_h_0()
            // (As tall as its rows, the card giving way to the column's height: it scrolls within.)
            .h(ROW_HEIGHT * count as f32)
            .flex_shrink(1.);
        let selector = format!("activity-all-{}", listed.slug());
        div()
            .debug_selector(move || selector)
            .w_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .flex_shrink(1.)
            .gap(space::S2)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S1)
                    .child(
                        Button::icon_only("activity-all-back", IconName::ChevronLeft, "Back to Activity")
                            .ghost()
                            .size(ButtonSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.drilldown = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(listed.title()))
                    .child(div().debug_selector(move || format!("activity-all-count-{count}")).text_ui(TypeSize::Caption).text_color(c.text_faint).child(count.to_string())),
            )
            .child(div().flex().flex_col().min_h_0().flex_shrink(1.).border_t_1().border_color(c.border_strong).pt(space::S1_5).child(rows))
            .into_any_element()
    }

    fn preview(&self, name: &str, preview: &Preview, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div().w_full().min_w_0().flex().flex_col().debug_selector(|| "activity-output-preview".into())
            .child(div().w_full().min_w_0().flex().items_center().gap(space::S2).px(space::S2)
                .child(Button::icon_only("activity-preview-back", IconName::ChevronLeft, "Back to Activity").ghost().size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.preview = None;
                        this.reading = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })))
                .child(div().flex_1().min_w_0().truncate().child(name.to_owned())))
            // (The popover scrolls as one: the preview has no scroll of its own.)
            .child(div().id("activity-preview-body").border_t_1().border_color(c.border_strong).p(space::S2)
                .child(match preview {
                    Preview::Text(text) => crate::panel::files::text_preview(name, text, text.lines().count(), cx),
                    Preview::CurrentFile(text) => div().flex().flex_col().gap(space::S2)
                        .child(div().debug_selector(|| "activity-current-file".into()).text_color(c.text_muted).child("Current file"))
                        .child(crate::panel::files::text_preview(name, text, text.lines().count(), cx)).into_any_element(),
                    Preview::Loading => div().text_color(c.text_muted).child("Reading…").into_any_element(),
                    Preview::Message(why) => div().text_color(c.text_muted).child(why.clone()).into_any_element(),
                }))
            .into_any_element()
    }
}

impl ActivityCard {
    /// What the card shows: the sections chosen, or a row opened in it, or Customize.
    fn content(&self, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        if let Some((name, preview)) = &self.preview {
            self.preview(name, preview, cx)
        } else if self.customizing {
            self.customize_view(cx)
        } else if let Some(drilldown) = self.drilldown.filter(|drilldown| !matches!(drilldown, Drilldown::All(listed) if self.listed_count(*listed, bars) == 0)) {
            match drilldown {
                Drilldown::Outputs(kind) => self.all_outputs_view(kind, cx),
                Drilldown::FinishedSessions => self.finished_sessions_view(bars, cx),
                Drilldown::All(listed) => self.all_view(listed, bars, cx),
            }
        } else if !self.loaded(bars, cx) {
            // Nothing drawn until every section has what its box said, so none jumps as it arrives.
            div()
                .debug_selector(|| "activity-loading".into())
                .h(px(72.))
                .flex()
                .items_center()
                .justify_center()
                .child(kuvo_ui::small::LoadingLabel::new("activity-loading-label", "Loading…"))
                .into_any_element()
        } else {
            let wake_label = bars.wake_label();
            // (Any conversation's, a bot's or not: shown once its box lists one, or says one is due.)
            let wake = self.wake_schedule.clone().filter(|schedule| wake_label.is_some() || schedule.read(cx).has_any()).map(|schedule| {
                let counts = schedule.read(cx).total().map(|total| total.to_string());
                let header_right = wake_label
                    .as_ref()
                    .filter(|l| l.starts_with("Waking") || l.contains("paused") || l.contains("due"))
                    .cloned()
                    .or(counts)
                    .or(wake_label.clone());
                let meta = header_right.map(|right| {
                    let is_status = wake_label.is_some();
                    div()
                        .when(is_status, |d| d.debug_selector(|| "activity-wake-status".into()))
                        .text_ui(TypeSize::Caption)
                        .text_color(c.text_faint)
                        .child(right)
                        .into_any_element()
                });
                self.section(bars, Section::WakeUps, meta, None, vec![schedule.into_any_element()], cx)
            });

            // As Codex orders its: how full it is, what's scheduled, what it made, who works for it,
            // then the rest; only those chosen.
            let shows = |section| self.shows(section, cx);
            let sections: Vec<AnyElement> = [
                self.context_strip(bars, cx).filter(|_| shows(Section::Context)),
                wake,
                self.outputs(bars, cx).filter(|_| shows(Section::Outputs)),
                self.pictures(bars, cx).filter(|_| shows(Section::Pictures)),
                self.sessions(bars, cx).filter(|_| shows(Section::Sessions)),
                self.subagents(bars, cx).filter(|_| shows(Section::Subagents)),
                self.side_chats(bars, cx).filter(|_| shows(Section::SideChats)),
                self.processes(bars, cx).filter(|_| shows(Section::Processes)),
            ]
            .into_iter()
            .flatten()
            .collect();

            // One calm note when there's nothing at all, never headings over nothing.
            let empty_note = sections.is_empty().then(|| {
                div()
                    .debug_selector(|| "activity-empty".into())
                    .px(space::S2)
                    .py(space::S3)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(space::S1)
                    .child(Icon::new(IconName::Activity).size(IconSize::Large).color(c.text_faint))
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Nothing here yet"))
                    .child(
                        div()
                            .max_w(px(280.))
                            .text_center()
                            .text_ui(TypeSize::Caption)
                            .text_color(c.text_muted)
                            .child("What it makes, the sessions and subagents it starts and what it runs show here."),
                    )
            });

            let mut list = div().flex().flex_col()
                .children(empty_note);

            // (Hairlines between sections, in the stronger border: the plain one doesn't show on
            // the card in dark.)
            for (index, section) in sections.into_iter().enumerate() {
                list = list.child(div().pt(px(10.)).pb(space::S2).when(index > 0, |d| d.border_t_1().border_color(c.border_strong)).child(section));
            }

            list.children(bars.failure.clone().map(|why| div().px(space::S2).pb(space::S2).child(kuvo_ui::Notice::said("work-bars-failure", kuvo_ui::Tone::Warning, why))))
                .child(div().py(space::S1).border_t_1().border_color(c.border_strong).child(self.customize_row(cx)))
                .into_any_element()
        }
    }

    /// The pictures its conversation shows, the latest first, each opening the image viewer
    /// among them all; none: no section.
    fn pictures(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let view = bars.conversation.clone()?;
        let pictures = view.upgrade()?.read(cx).activity_pictures();
        if pictures.is_empty() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let more = pictures.len().saturating_sub(PICTURES_SHOWN);
        let tiles = pictures.iter().rev().take(PICTURES_SHOWN).map(|picture| {
            let (id, name) = (picture.id.clone(), picture.name.clone().unwrap_or_else(|| "Picture".into()));
            let view = view.clone();
            tile(format!("activity-picture-{}", picture.id), picture.thumb.clone(), cx)
                .tooltip(move |_, cx| Tooltip::new(name.clone()).build(cx))
                .on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| view.open_picture(&id, window, cx)).ok();
                })
        });
        let count = div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(pictures.len().to_string()).into_any_element();
        let body = div()
            .debug_selector(|| "activity-pictures-strip".into())
            .flex()
            .flex_wrap()
            .gap(space::S1_5)
            .px(space::S2)
            .pt(space::S1)
            .pb(space::S1_5)
            .children(tiles)
            .children((more > 0).then(|| more_tile(format!("activity-pictures-more-{more}"), format!("+{more}"), cx)))
            .into_any_element();
        Some(self.section(bars, Section::Pictures, Some(count), None, vec![body], cx))
    }

    /// The card's last row: Customize, which shows a switch a section in its place.
    fn customize_row(&self, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let hover = c.hover;
        div()
            .id("activity-customize")
            .debug_selector(|| "activity-customize".into())
            .h(px(30.))
            .px(space::S2)
            .flex()
            .items_center()
            .gap(space::S2)
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |d| d.bg(hover))
            .focus_visible(move |d| d.bg(hover).border_1().border_color(c.accent))
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(slot(Icon::new(IconName::Sliders).size(IconSize::Nav).color(c.text_faint)))
            .child("Customize")
            .on_click(cx.listener(|this, _, window, cx| {
                this.customizing = true;
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Customize: each section with its switch, kept by this computer's box (Settings ›
    /// Conversations has the same switches).
    fn customize_view(&self, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let sections = self.sections.read(cx);
        let rows = Section::ALL.into_iter().map(|section| {
            let on = sections.shows(section, cx);
            let model = self.sections.downgrade();
            let selector = format!("activity-customize-{}", section.id());
            div()
                .debug_selector(move || selector)
                .h(px(30.))
                .px(space::S2)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S2)
                .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(section.title()))
                .child(kuvo_ui::small::Switch::new(SharedString::from(format!("activity-switch-{}", section.id())), on)
                    .on_change(move |on, _, cx| { model.update(cx, |sections, cx| sections.set(section, on, cx)).ok(); }))
        });
        let note = (!sections.kept()).then(|| {
            div().debug_selector(|| "activity-customize-unkept".into()).px(space::S2).pt(space::S1).text_ui(TypeSize::Caption).text_color(c.text_muted)
                .child("Kuvo on this computer doesn’t keep this yet: it holds until the app quits.")
        });
        div()
            .debug_selector(|| "activity-customize-view".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(div().flex().items_center().gap(space::S2).px(space::S1).pb(space::S1)
                .child(Button::icon_only("activity-customize-back", IconName::ChevronLeft, "Back to Activity").ghost().size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.customizing = false;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Customize")))
            .children(rows)
            .children(note)
            .children(sections.failure.clone().map(|why| div().px(space::S2).pt(space::S1).child(kuvo_ui::Notice::said("activity-customize-failure", kuvo_ui::Tone::Warning, why))))
            .into_any_element()
    }
}

impl Render for ActivityCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(activity) = self.activity.upgrade() else { return div().into_any_element() };
        let bars = activity.read(cx);
        let c = cx.theme().colors.clone();
        let content = self.content(bars, cx);
        let shadow = cx.theme().elevated_shadow();
        // (A list of all of a section's rows scrolls within; the card gives way to the column.)
        let listing = matches!(self.drilldown, Some(Drilldown::All(listed)) if self.listed_count(listed, bars) > 0) && self.preview.is_none() && !self.customizing;
        let measured = self.card_width.clone();
        // (One floating card at the top of its column, as tall as what it holds and scrolling
        // within past the column's height; nothing closes it but its button.)
        div()
            .id("conversation-activity-popover")
            .debug_selector(|| "conversation-activity-popover".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && (this.preview.is_some() || this.customizing || this.drilldown.is_some()) {
                    this.back(cx);
                    cx.stop_propagation();
                }
            }))
            .tab_group()
            .w_full()
            .flex_none()
            .max_h_full()
            .overflow_y_scroll()
            .px(space::S1_5)
            .py(space::S1)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border_strong)
            .rounded(radius::POPOVER)
            .shadow(shadow)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .when(listing, |d| d.flex().flex_col())
            // (How wide it's drawn: its headings' words for its width, drawn again as it changes.)
            .child(gpui::canvas(
                move |bounds, window, cx| {
                    // (Drawn again once this frame's drawn: a refresh while it's drawn does nothing.)
                    if measured.replace(bounds.size.width) != bounds.size.width {
                        window.defer(cx, |window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            ).absolute().size_full())
            .child(content)
            .into_any_element()
    }
}

/// The summarize point's choices, the one in use checked, in its box's words; picking one sends
/// it to the box.
fn summarize_menu(summarize: Summarize, activity: WeakEntity<WorkBars>, cx: &mut App) -> Entity<kuvo_ui::menu::Menu> {
    cx.new(|cx| {
        let mut menu = kuvo_ui::menu::Menu::new(cx).width(px(150.));
        for choice in &summarize.choices {
            let (id, activity) = (choice.id.clone(), activity.clone());
            let mut entry = kuvo_ui::menu::MenuEntry::new(choice.title.clone()).checked(choice.id == summarize.value)
                .on_select(move |_, cx| { activity.update(cx, |bars, cx| bars.pick_summarize(id.clone(), cx)).ok(); });
            if let Some(line) = &choice.line {
                entry = entry.detail(line.clone());
            }
            menu = menu.entry(entry);
        }
        if let Some(line) = &summarize.line {
            menu = menu.separator().header(line.clone());
        }
        menu
    })
}

/// "412k of 1M", or "412k used" where its box doesn't know the model's window.
fn context_words(context: &ContextSize) -> String {
    match context.window {
        Some(window) => format!("{} of {}", short_tokens(context.used), short_tokens(window)),
        None => format!("{} used", short_tokens(context.used)),
    }
}

/// Near (or past) where it's summarized by itself.
pub(crate) fn context_near(context: &ContextSize) -> bool {
    context.summarize_at.is_some_and(|at| context.used as f64 >= at as f64 * NEAR_SUMMARY)
}

/// A slim bar of used against the window, with a tick at the summarize point; none without a window.
fn context_bar(context: &ContextSize, cx: &App) -> Option<AnyElement> {
    let window = context.window.filter(|window| *window > 0)? as f32;
    let c = &cx.theme().colors;
    let near = context_near(context);
    // (From 0: nothing used yet draws no sliver.)
    let fill = if context.used == 0 { 0. } else { (context.used as f32 / window).clamp(0.015, 1.) };
    let tick = context.summarize_at.map(|at| at as f32 / window).filter(|tick| *tick > 0. && *tick < 1.);
    Some(div()
        .debug_selector(|| "activity-context-bar".into())
        .relative()
        .w_full()
        .h(px(3.))
        .rounded(radius::PILL)
        .bg(c.text.opacity(0.1))
        .child(div().h_full().w(relative(fill)).rounded(radius::PILL).bg(if near { c.warning } else { c.text_muted }))
        .children(tick.map(|tick| div()
            .debug_selector(|| "activity-context-tick".into())
            .absolute()
            .top(px(-3.))
            .left(relative(tick))
            .w(px(1.))
            .h(px(9.))
            .rounded(px(1.))
            .bg(if near { c.warning } else { c.border_strong })))
        .into_any_element())
}

/// A row's icon in a slot as wide as an agent's mark with its ring, so every row's name starts
/// on one line.
fn slot(icon: impl IntoElement) -> gpui::Div {
    div().flex().flex_none().items_center().justify_center().size(px(20.)).child(icon)
}

fn popover_row(row: TextRow, cx: &App) -> gpui::Stateful<gpui::Div> {
    let hover = cx.theme().colors.hover;
    unlit_row(row, cx).hover(move |d| d.bg(hover))
}

/// A row of the card without a hover of its own: what holds it has one.
fn unlit_row(row: TextRow, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    row.into_div(cx)
        .flex_none()
        .h(px(30.))
        .px(space::S2)
        .rounded(radius::NAV)
        .tab_index(0)
        .cursor_pointer()
        .focus_visible(|d| d.bg(c.hover).border_1().border_color(c.accent))
}

/// A command cut in its middle: its program whole, then as much of its end as fits ("npx
/// …features/signup/**/*.test.tsx"), where commands left running tell themselves apart.
fn command_words(line: &str) -> gpui::Div {
    let line = line.trim();
    let (program, rest) = line.split_once(' ').map_or((line, ""), |(program, rest)| (program, rest));
    div().w_full().min_w_0().flex().overflow_hidden().whitespace_nowrap()
        .child(div().flex_none().child(program.to_owned()))
        .children((!rest.is_empty()).then(|| div().min_w_0().overflow_hidden().text_ellipsis_start().child(format!(" {rest}"))))
}

/// A picture's small tile, as D1 draws them: its small copy, or an image mark until it's read.
fn tile(selector: String, thumb: Option<std::sync::Arc<gpui::Image>>, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    let look = match thumb {
        Some(image) => gpui::img(image).size_full().rounded(radius::SMALL - px(1.)).object_fit(gpui::ObjectFit::Cover).into_any_element(),
        None => div().size_full().bg(c.sunken).flex().items_center().justify_center()
            .child(Icon::new(IconName::Image).size(IconSize::Nav).color(c.icon)).into_any_element(),
    };
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex_none()
        .w(px(TILE.0))
        .h(px(TILE.1))
        .rounded(radius::SMALL)
        .overflow_hidden()
        .border_1()
        .border_color(c.border)
        .cursor_pointer()
        .tab_index(0)
        .child(look)
}

/// How many more there are than the tiles shown, in a tile of the same size: outlined, no fill.
fn more_tile(selector: impl Into<String>, words: String, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    let selector = selector.into();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex_none()
        .w(px(TILE.0))
        .h(px(TILE.1))
        .rounded(radius::SMALL)
        .border_1()
        .border_color(c.border_strong)
        .flex()
        .items_center()
        .justify_center()
        .text_ui(TypeSize::Caption)
        .text_color(c.text_muted)
        .child(words)
}

/// A one-size segmented control: every choice as wide and as tall as the others, picked or not
/// (the picked one lifted on the track); each `(selector, label, count, value)`.
fn segmented<T: Copy + PartialEq + 'static>(
    choices: Vec<(String, &'static str, Option<usize>, T)>,
    picked: T,
    pick: impl Fn(&mut ActivityCard, T, &mut Window, &mut Context<ActivityCard>) + Clone + 'static,
    cx: &Context<ActivityCard>,
) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .debug_selector(|| "activity-segmented".into())
        .w_full()
        .flex()
        .p(px(2.))
        .gap(px(2.))
        .rounded(radius::NAV)
        .bg(c.element)
        .border_1()
        .border_color(c.border)
        .children(choices.into_iter().map(|(selector, label, count, value)| {
            let on = value == picked;
            let pick = pick.clone();
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex_1()
                .min_w_0()
                .h(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .rounded(radius::SMALL)
                // (The same border either way, so picking one never changes its size.)
                .border_1()
                .border_color(if on { c.border_strong } else { gpui::transparent_black() })
                .when(on, |d| d.bg(c.element_raised))
                .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(c.hover)))
                .text_ui(TypeSize::Caption)
                .text_color(if on { c.text } else { c.text_muted })
                .child(div().truncate().child(label))
                .children(count.map(|count| div().text_color(c.text_faint).child(count.to_string())))
                .on_click(cx.listener(move |this, _, window, cx| pick(this, value, window, cx)))
        }))
        .into_any_element()
}

fn format_uptime(started_ms: f64, now_ms: f64) -> Option<String> {
    if started_ms <= 0. || now_ms < started_ms {
        return None;
    }
    let secs = ((now_ms - started_ms) / 1_000.).round() as u64;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3_600 {
        Some(format!("{}m", secs / 60))
    } else {
        Some(format!("{}h", secs / 3_600))
    }
}

/// The Outputs shelf an output goes on, for kind-filtered "+N more" drill-downs: as its box files
/// it (`shelf`); from a box before it did, by its kind alone, never by its name.
pub fn output_kind(artifact: &Artifact) -> OutputKind {
    match artifact.shelf.as_deref() {
        Some("images") => OutputKind::Images,
        Some("data") => OutputKind::Data,
        Some("code") => OutputKind::Code,
        Some("docs") => OutputKind::Docs,
        _ => match artifact.kind.as_str() {
            "image" => OutputKind::Images,
            "code" => OutputKind::Code,
            "download" => OutputKind::Data,
            _ => OutputKind::Docs,
        },
    }
}

fn output_icon(artifact: &Artifact) -> IconName {
    match output_kind(artifact) {
        OutputKind::Images => IconName::Image,
        OutputKind::Data => IconName::Chart,
        OutputKind::Code => IconName::Terminal,
        OutputKind::Docs | OutputKind::All => {
            if artifact.kind == "page" {
                IconName::Globe
            } else {
                IconName::File
            }
        }
    }
}

/// For each listed file whose name another listed file has too, the end of its folder that tells
/// them apart (`src`, `tests`; `kuvo/src` where the last folders match too).
fn telling_folders(artifacts: &[Artifact]) -> HashMap<String, String> {
    let mut by_name: HashMap<&str, Vec<&Artifact>> = HashMap::new();
    for artifact in artifacts {
        by_name.entry(artifact.name.as_str()).or_default().push(artifact);
    }
    let mut told = HashMap::new();
    for same in by_name.into_values().filter(|same| same.len() > 1) {
        let folders: Vec<Vec<&str>> = same.iter()
            .map(|artifact| artifact.path.rsplit('/').skip(1).filter(|part| !part.is_empty()).collect())
            .collect();
        let deepest = folders.iter().map(Vec::len).max().unwrap_or(0);
        // The fewest folders from the end that make each one's differ (all of them, at most).
        let depth = (1..=deepest.max(1)).find(|depth| {
            let ends: HashSet<Vec<&str>> = folders.iter().map(|parts| parts.iter().take(*depth).copied().collect()).collect();
            ends.len() == folders.len()
        }).unwrap_or(deepest.max(1));
        for (artifact, parts) in same.iter().zip(&folders) {
            let mut end: Vec<&str> = parts.iter().take(depth).copied().collect();
            end.reverse();
            if !end.is_empty() {
                told.insert(artifact.id.clone(), end.join("/"));
            }
        }
    }
    told
}

fn ext_tag(name: &str) -> String {
    name.rsplit('.')
        .next()
        .filter(|ext| ext.len() <= 4 && *ext != name)
        .map(|ext| ext.to_ascii_uppercase())
        .unwrap_or_else(|| "FILE".into())
}

/// Middle-truncates long filenames so distinguishing suffixes stay visible.
fn middle_trim(name: &str, max_chars: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max_chars || max_chars < 10 {
        return name.to_owned();
    }
    let tail = (max_chars / 3).clamp(4, 11);
    let head = max_chars.saturating_sub(tail + 1);
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}…{end}")
}

const CAPTION_LIMIT: usize = 15;

fn is_caption_sep(ch: char) -> bool {
    matches!(ch, '-' | '_' | ' ' | '.' | '/')
}

fn strip_extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 5
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => name,
    }
}

fn shared_prefix_bytes(stems: &[&str]) -> usize {
    if stems.len() < 2 {
        return 0;
    }
    let first = stems[0];
    let mut raw_bytes = 0usize;
    let mut raw_chars = 0usize;
    let mut sep_bytes = 0usize;
    let mut iters: Vec<_> = stems[1..].iter().map(|s| s.chars()).collect();
    for ch in first.chars() {
        if iters.iter_mut().all(|it| it.next() == Some(ch)) {
            raw_bytes += ch.len_utf8();
            raw_chars += 1;
            if is_caption_sep(ch) {
                sep_bytes = raw_bytes;
            }
        } else {
            break;
        }
    }
    if sep_bytes > 0 && stems.iter().all(|s| s.len() > sep_bytes) {
        return sep_bytes;
    }
    if raw_chars >= 6 && stems.iter().all(|s| s.len() > raw_bytes) {
        // Keep at least a couple of characters of context if stripping leaves 1-char tails.
        let min_tail = stems.iter().map(|s| s[raw_bytes..].chars().count()).min().unwrap_or(0);
        if min_tail >= 2 {
            return raw_bytes;
        }
        let back = 2 - min_tail;
        let keep_chars = raw_chars.saturating_sub(back);
        if keep_chars >= 4 {
            let cut = first.char_indices().nth(keep_chars).map_or(0, |(idx, _)| idx);
            if stems.iter().all(|s| s.len() > cut) {
                return cut;
            }
        }
    }
    0
}

fn shared_suffix_bytes(stems: &[&str]) -> usize {
    if stems.len() < 2 {
        return 0;
    }
    let first = stems[0];
    let mut raw_bytes = 0usize;
    let mut sep_bytes = 0usize;
    let mut iters: Vec<_> = stems[1..].iter().map(|s| s.chars().rev()).collect();
    for ch in first.chars().rev() {
        if iters.iter_mut().all(|it| it.next() == Some(ch)) {
            raw_bytes += ch.len_utf8();
            if is_caption_sep(ch) {
                sep_bytes = raw_bytes;
            }
        } else {
            break;
        }
    }
    if sep_bytes > 0 && stems.iter().all(|s| s.len() > sep_bytes) {
        sep_bytes
    } else {
        0
    }
}

fn take_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn join_pair(first: &str, last: &str, limit: usize) -> String {
    let first_len = first.chars().count();
    let last_len = last.chars().count();
    if first_len + 1 + last_len <= limit {
        return format!("{first}-{last}");
    }
    let tail_budget = last_len.min((limit / 2).max(4));
    let head_budget = limit.saturating_sub(tail_budget + 1);
    if head_budget >= 3 {
        let head = take_chars(first, head_budget);
        let tail = if last_len <= tail_budget {
            last.to_owned()
        } else {
            take_chars(last, tail_budget)
        };
        format!("{head}-{tail}")
    } else {
        take_chars(first, limit.saturating_sub(1)) + "…"
    }
}

fn compact_stem(stem: &str, limit: usize) -> String {
    if stem.chars().count() <= limit {
        return stem.to_owned();
    }
    let tokens: Vec<&str> = stem.split(|c| matches!(c, '-' | '_' | ' ')).filter(|t| !t.is_empty()).collect();
    match tokens.as_slice() {
        [first, .., last] if tokens.len() >= 2 => join_pair(first, last, limit),
        _ => middle_trim(stem, limit),
    }
}

/// Builds readable, distinct captions for the visible thumbnail strip: drops extensions and any
/// prefix (or suffix, when needed) shared across visible names, then keeps distinguishing tokens
/// within the tile's width. Full filenames remain on hover.
fn strip_captions(names: &[&str]) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let raw_stems: Vec<&str> = names.iter().map(|name| strip_extension(name)).collect();
    let prefix = shared_prefix_bytes(&raw_stems);
    let mut trimmed: Vec<&str> = raw_stems
        .iter()
        .map(|s| s[prefix..].trim_start_matches(is_caption_sep))
        .collect();
    if trimmed.iter().any(|s| s.is_empty()) {
        trimmed = raw_stems.clone();
    }
    if trimmed.len() >= 2 && trimmed.iter().any(|s| s.chars().count() > CAPTION_LIMIT) {
        let suffix = shared_suffix_bytes(&trimmed);
        if suffix > 0 {
            let shortened: Vec<&str> = trimmed
                .iter()
                .map(|s| s[..s.len() - suffix].trim_end_matches(is_caption_sep))
                .collect();
            if shortened.iter().all(|s| !s.is_empty()) {
                trimmed = shortened;
            }
        }
    }

    let mut captions: Vec<String> = trimmed.iter().map(|s| compact_stem(s, CAPTION_LIMIT)).collect();

    // If shortening made two visible tiles collide, switch each colliding tile to its first
    // differing token (paired with its trailing token when it fits), or fall back to extensions.
    let mut seen: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, cap) in captions.iter().enumerate() {
        seen.entry(cap.clone()).or_default().push(idx);
    }
    for group in seen.into_values().filter(|g| g.len() > 1) {
        let tokenized: Vec<Vec<&str>> = group
            .iter()
            .map(|&i| trimmed[i].split(|c| matches!(c, '-' | '_' | ' ')).filter(|t| !t.is_empty()).collect())
            .collect();
        let max_tokens = tokenized.iter().map(Vec::len).max().unwrap_or(0);
        let diff_at = (0..max_tokens).find(|&pos| {
            let first = tokenized[0].get(pos).copied();
            tokenized[1..].iter().any(|toks| toks.get(pos).copied() != first)
        });
        let mut resolved = Vec::with_capacity(group.len());
        if let Some(pos) = diff_at {
            for toks in &tokenized {
                let candidate = match (toks.get(pos).copied(), toks.last().copied()) {
                    (Some(diff), Some(last)) if pos + 1 < toks.len() && diff != last => {
                        join_pair(diff, last, CAPTION_LIMIT)
                    }
                    (Some(diff), _) => {
                        if diff.chars().count() <= CAPTION_LIMIT {
                            diff.to_owned()
                        } else {
                            middle_trim(diff, CAPTION_LIMIT)
                        }
                    }
                    _ => String::new(),
                };
                resolved.push(candidate);
            }
        }
        let unique = resolved.len() == group.len()
            && resolved.iter().all(|s| !s.is_empty())
            && resolved.iter().collect::<HashSet<_>>().len() == group.len();
        if unique {
            for (idx, cap) in group.into_iter().zip(resolved) {
                captions[idx] = cap;
            }
        } else {
            for idx in group {
                let name = names[idx];
                captions[idx] = if name.chars().count() <= CAPTION_LIMIT {
                    name.to_owned()
                } else {
                    middle_trim(name, CAPTION_LIMIT)
                };
            }
        }
    }
    captions
}

fn append_outputs(outputs: &mut Outputs, page: Outputs) {
    let mut ids: HashSet<_> = outputs.artifacts.iter().map(|artifact| artifact.id.clone()).collect();
    outputs.artifacts.extend(page.artifacts.into_iter().filter(|artifact| ids.insert(artifact.id.clone())));
    outputs.next = page.next;
    // (Each page says how every computer answered it, its words winning; but one an earlier page
    // had words for keeps them: its newer rows that page left out are still missing.)
    let mut computers = page.computers;
    for earlier in std::mem::take(&mut outputs.computers).into_iter().filter(|computer| computer.note().is_some()) {
        match computers.iter_mut().find(|computer| computer.id == earlier.id) {
            Some(now) if now.note().is_none() => *now = earlier,
            Some(_) => {}
            None => computers.push(earlier),
        }
    }
    outputs.computers = computers;
}

fn refresh_outputs<E>(mut first: Outputs, pages: usize, mut next: impl FnMut(&str) -> Result<Outputs, E>) -> Result<Outputs, E> {
    for _ in 1..pages {
        let Some(cursor) = first.next.as_deref() else { break };
        let page = next(cursor)?;
        append_outputs(&mut first, page);
    }
    Ok(first)
}

fn read_thumbnail(client: &BoxClient, artifact: Artifact) -> (String, Version, Option<std::sync::Arc<gpui::Image>>) {
    let fetched = client.artifact_bytes(&artifact).or_else(|error| match &error {
        kuvo_box::Error::Unreachable(_) => client.artifact_bytes(&artifact),
        kuvo_box::Error::Refused(refusal) if refusal.status >= 500 => client.artifact_bytes(&artifact),
        _ => Err(error),
    });
    let image = fetched.ok().and_then(|bytes| match crate::pictures::shown(bytes) {
        crate::pictures::Read::Shown { thumb, .. } => Some(thumb),
        _ => None,
    });
    (artifact.id, artifact.latest, image)
}

fn read_preview(client: &BoxClient, artifact: &Artifact) -> Preview {
    // For tracked files the artifact record points at Git rather than keeping a second copy.
    if artifact.gone.is_none() && artifact.latest.reason.as_deref() == Some("git") {
        return match client.read_text(&artifact.path) {
            Ok(file) if file.text => Preview::CurrentFile(file.content),
            Ok(_) => Preview::Message("A preview isn’t available for this file type.".into()),
            Err(error) => Preview::Message(error.to_string()),
        };
    }
    let bytes = match client.artifact_bytes(artifact) {
        Ok(bytes) => bytes,
        Err(error) => return Preview::Message(error.to_string()),
    };
    let media_type = artifact.media_type.split(';').next().unwrap_or_default();
    if (media_type.starts_with("text/") || media_type == "application/json")
        && let Ok(text) = String::from_utf8(bytes)
    {
        return Preview::Text(text);
    }
    Preview::Message("A preview isn’t available for this file type.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{Replies, StandIn};
    use serde_json::json;

    /// An output goes on the shelf its box files it on (#5196); from a box before it did, by its
    /// kind alone, never guessed from its name.
    #[test]
    fn an_output_goes_on_the_shelf_its_box_says() {
        let output = |kind: &str, name: &str, shelf: Option<&str>| {
            let mut row = json!({ "id": "o1", "path": format!("/tmp/{name}"), "name": name, "kind": kind, "type": "text/plain", "latest": { "n": 1 } });
            if let Some(shelf) = shelf {
                row["shelf"] = json!(shelf);
            }
            output_kind(&serde_json::from_value::<Artifact>(row).unwrap())
        };
        assert_eq!(output("document", "sales.csv", Some("data")), OutputKind::Data);
        assert_eq!(output("file", "main.rs", Some("code")), OutputKind::Code);
        assert_eq!(output("download", "shot.png", Some("images")), OutputKind::Images);
        assert_eq!(output("code", "notes.md", Some("docs")), OutputKind::Docs);
        // A box before it filed them: by its kind alone.
        assert_eq!(output("document", "sales.csv", None), OutputKind::Docs);
        assert_eq!(output("file", "shot.png", None), OutputKind::Docs);
        assert_eq!(output("image", "shot", None), OutputKind::Images);
        assert_eq!(output("code", "Makefile", None), OutputKind::Code);
        assert_eq!(output("download", "bundle.zip", None), OutputKind::Data);
    }

    #[gpui::test]
    fn failed_activity_is_last_known_and_work_retries_the_same_timestamp(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1000.);
        let bars = cx.update(|cx| cx.new(|cx| WorkBars::new(BoxClient::new(stand_in.clone()), BoxClient::new(stand_in.clone()), "ses_mira".into(), false, cx)));
        cx.update(|cx| bars.update(cx, |bars, cx| {
            bars.set_bot(Some("bot_mira".into()), cx);
            bars.work_changed(Some(1.), cx);
        }));
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(bars.read(cx).is_running());
            assert_eq!(bars.read(cx).work_seen, Some(1.));
        });

        stand_in.set_down(true);
        cx.update(|cx| bars.update(cx, |bars, cx| {
            bars.work_changed(Some(2.), cx);
            bars.take_background_update(Followed::Failed(kuvo_box::Error::Unreachable("offline".into())), cx);
        }));
        cx.run_until_parked();
        cx.update(|cx| {
            let bars = bars.read(cx);
            assert!(!bars.is_running());
            assert_eq!(bars.work_seen, Some(1.));
            assert!(!bars.active_rows.is_empty());
        });

        stand_in.set_down(false);
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        cx.update(|cx| {
            let bars = bars.read(cx);
            assert_eq!(bars.work_seen, Some(2.));
            assert!(bars.is_running());
        });
        cx.update(|cx| bars.update(cx, |bars, cx| {
            bars.work_disconnected(cx);
            assert!(!bars.is_running());
            assert!(!bars.active_rows.is_empty());
        }));
    }

    #[gpui::test]
    fn session_rows_use_box_activity_and_are_kept_when_it_is_unchanged(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1000.);
        cx.update(|cx| {
            let bars = cx.new(|cx| WorkBars::new(BoxClient::new(stand_in.clone()), BoxClient::new(stand_in), "ses_mira".into(), false, cx));
            bars.update(cx, |bars, cx| {
                bars.set_bot(Some("bot_mira".into()), cx);
                bars.read_at_once(cx);
                let background: Background = serde_json::from_value(json!({ "activity": {
                    "working": 2, "asking": 1, "sessions": [
                        { "session": "ses_signup", "title": "Sign-up", "state": "working" },
                        { "session": "ses_cms", "title": "CMS", "state": "asking" },
                        { "session": "ses_extra", "title": "On another computer", "state": "working", "computer": "peer" }
                    ]
                }})).unwrap();
                bars.take_background(background.clone(), cx);
                let first = bars.active_rows.clone();
                assert_eq!(first.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["ses_signup", "ses_cms", "ses_extra"]);
                bars.take_background(background, cx);
                assert!(Rc::ptr_eq(&first, &bars.active_rows));
            });
        });
    }

    #[gpui::test]
    fn current_bot_work_replaces_a_failed_background_snapshot(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1000.);
        stand_in.set_bot_work("bot_mira", vec![]);
        cx.update(|cx| {
            let client = BoxClient::new(stand_in);
            let bars = cx.new(|cx| WorkBars::new(client.clone(), client.clone(), "ses_mira".into(), false, cx));
            bars.update(cx, |bars, cx| {
                bars.set_bot(Some("bot_mira".into()), cx);
                let background: Background = serde_json::from_value(json!({ "activity": {
                    "working": 1, "asking": 0, "sessions": [
                        { "session": "ses_previous", "title": "Previous work", "state": "working" }
                    ]
                }})).unwrap();
                bars.take_background(background.clone(), cx);
                bars.take_work(client.bot_work("bot_mira").unwrap());
                assert!(bars.is_running());
                assert_eq!(bars.active_rows[0].id, "ses_previous");

                bars.take_background_update(Followed::Failed(kuvo_box::Error::Unreachable("offline".into())), cx);
                assert!(!bars.is_running());
                assert_eq!((bars.activity().working, bars.activity().asking), (0, 0));
                assert!(bars.active_rows.is_empty());

                bars.work_disconnected(cx);
                assert!(!bars.is_running());
                assert_eq!((bars.activity().working, bars.activity().asking), (0, 0));
                assert!(bars.active_rows.is_empty());

                bars.take_background(background, cx);
                assert!(bars.is_running());
                assert_eq!(bars.active_rows[0].id, "ses_previous");
            });
        });
    }

    /// A live popover draws nothing until its box has said what runs for the conversation (and,
    /// a bot's, its work), or that it couldn't: until then it shows it loading.
    #[gpui::test]
    fn the_popover_waits_until_what_runs_and_a_bots_work_are_heard(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1000.);
        cx.update(|cx| {
            let bars = cx.new(|cx| WorkBars::new(BoxClient::new(stand_in.clone()), BoxClient::new(stand_in.clone()), "ses_mira".into(), true, cx));
            bars.update(cx, |bars, cx| {
                assert!(!bars.heard(), "nothing said yet");
                bars.take_background_update(Followed::Failed(kuvo_box::Error::Unreachable("offline".into())), cx);
                assert!(bars.heard(), "a box that couldn't say is heard too: no endless loading");
                bars.set_bot(Some("bot_mira".into()), cx);
                assert!(!bars.heard(), "a bot's conversation waits for its work too");
                bars.take_work(Work::default());
                assert!(bars.heard());
            });
        });
    }

    #[test]
    fn a_live_update_refreshes_the_loaded_range_using_new_cursors() {
        fn page(ids: &[&str], next: Option<&str>) -> Outputs {
            serde_json::from_value(json!({
                "artifacts": ids.iter().map(|id| json!({
                    "id": id, "path": "/tmp/output", "name": "output",
                    "kind": "file", "type": "text/plain", "latest": {"n": 1}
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
                "artifacts": [{ "id": id, "path": "/tmp/output", "name": "output", "kind": "file", "type": "text/plain", "latest": {"n": 1} }],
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
            { "id": "a", "path": "/w/gpui/kuvo/src/fleet.rs", "name": "fleet.rs", "kind": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "b", "path": "/w/gpui/kuvo/tests/fleet.rs", "name": "fleet.rs", "kind": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "c", "path": "/w/gpui/kuvo/src/lib.rs", "name": "lib.rs", "kind": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "d", "path": "/w/one/src/mod.rs", "name": "mod.rs", "kind": "code", "type": "text/plain", "latest": { "n": 1 } },
            { "id": "e", "path": "/w/two/src/mod.rs", "name": "mod.rs", "kind": "code", "type": "text/plain", "latest": { "n": 1 } },
        ])).unwrap();
        let told = telling_folders(&listed);
        assert_eq!(told.get("a").map(String::as_str), Some("src"));
        assert_eq!(told.get("b").map(String::as_str), Some("tests"));
        assert_eq!(told.get("c"), None, "a name only one has needs no folder");
        assert_eq!((told.get("d").map(String::as_str), told.get("e").map(String::as_str)), (Some("one/src"), Some("two/src")));
    }

    #[test]
    fn mixed_activity_says_what_waits_on_you_first() {
        let words = |working, asking, roomy| { let (a, b) = counts_words(working, asking, roomy); (a.as_deref().map(str::to_owned), b) };
        assert_eq!(words(2, 1, true), (Some("1 waiting for you".into()), Some(" · 2 working".into())));
        assert_eq!(words(2, 1, false), (Some("1 waiting".into()), Some(" · 2 working".into())), "a narrow card says it shorter");
        assert_eq!(words(2, 0, true), (None, Some("2 working".into())));
        assert_eq!(words(0, 3, true), (Some("3 waiting for you".into()), None));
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
