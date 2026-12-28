//! Conversation activity: a column of its own right of the chat, opened and closed only by its
//! header button, holding one floating card: a line for each section chosen (Customize, kept by
//! this computer's box), which already says what's going on in it and opens the whole list in the
//! card's place. The chat narrows to make room for it, and it stays open while you read, scroll,
//! type and click in the chat. The activity feeds stay live while it's closed.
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
use kuvo_box::background::{Activity, ActivitySession, Background, FINISHED_FIRST, PAGES};
use kuvo_box::bots::{EndedGroup, WorkSession, WorkState};
use kuvo_box::follow::Followed;
use kuvo_box::group_chats::{GroupChatSummary, Reference};
use kuvo_box::session_context::{ContextSize, SessionContext, Summarize, short_tokens};
use kuvo_box::side_chats::SideChats;
use kuvo_box::subagents::Subagents;
use kuvo_box::wakes::{Cancel, Schedule};
use kuvo_box::{BoxClient, Follow, SectionLine, Where};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StatusDot, StyledType, TypeSize,
    icon::{Mark, provider_mark, provider_mark_color},
    menu::Tooltip,
    summary::{SUMMARY_ROW, SummaryEntry, SummaryHeader, SummaryLine, SummaryQuestion, Voice},
    text_field::{TextField, TextFieldEvent},
    theme::{radius, space},
};

use crate::activity_sections::{Section, Sections};
use crate::dots::Dot;
use crate::group_chats::GroupChats;
use crate::older::Older;
use held::Standing;

mod card;
mod held;
mod lines;
mod lists;
mod outputs;

pub use card::ActivityCard;
pub(crate) use lines::context_near;

use outputs::{append_outputs, is_picture, output_icon, read_preview, read_thumbnail, refresh_outputs, telling_folders, Preview};

/// Opens a session's conversation (the workspace's, handed in).
pub type Opener = Rc<dyn Fn(&str, Option<&str>, &mut Window, &mut App)>;
/// Opens a group chat by its id (the workspace's, handed in).
pub type GroupOpener = Rc<dyn Fn(&str, &mut Window, &mut App)>;
type GroupChatOpener = Rc<dyn Fn(&Reference, &mut Window, &mut App)>;
/// Opens what the side panel shows for this conversation: a process's output, its subagents, a side
/// chat (the workspace's, handed in).
pub type PanelOpener = Rc<dyn Fn(crate::panel::Arrival, &mut Window, &mut App)>;
/// Opens the Activity column right of the chat, or closes it (the workspace's, handed in).
pub type ActivityToggle = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type BotLook = Rc<dyn Fn(&str, &App) -> Option<(String, Look)>>;

/// Only the sections being reopened participate. A closed column waits
/// for nothing beyond the background feed used by the chat header.
#[derive(Default)]
struct Resuming {
    background: Option<Followed<Background>>,
    context: Option<kuvo_box::Result<(BoxClient, SessionContext)>>,
    waiting: HashSet<Section>,
    failed: bool,
}

pub(crate) enum ActivityRead {
    Waiting,
    Ready,
    Failed,
}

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
    /// It said what runs at least once: until then there's nothing to say, not nothing running.
    background_known: bool,
    /// Its feed's sessions at work, and those that were on a computer that can't be reached now
    /// (its subagents are counted apart, from the box's list of them), and its bot's that ended,
    /// as rows.
    active_rows: Rc<[SessionRow]>,
    recent_rows: Rc<[SessionRow]>,
    /// Those that ended before the ones its feed lists, as far as they've been read.
    older: Older<WorkSession>,
    /// What its list is searched for (lowercase), and what its box found of it past those read.
    sought: Option<(String, Older<WorkSession>)>,
    /// The client of this computer's box, which keeps the card's sections.
    nearest: BoxClient,
    /// Its Activity column is on screen.
    shown: bool,
    toggle: Option<ActivityToggle>,
    trigger_focus: FocusHandle,
    now: Option<f64>,
    stopping: HashSet<String>,
    failure: Option<String>,
    opener: Option<Opener>,
    group_opener: Option<GroupOpener>,
    /// The group chats as they are now, and how one opens.
    group_chats: Option<(Entity<GroupChats>, GroupChatOpener)>,
    _group_chats: Option<Subscription>,
    panel: Option<PanelOpener>,
    bot_look: Option<BotLook>,
    // While a covered chat is catching up, the card and its header
    // must keep showing the same Activity until the chat is ready too.
    resuming: Option<Resuming>,
    _background_task: Option<Task<()>>,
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

/// How long a search of its sessions waits for the next key before its box is asked.
const SEEK_WAITS: std::time::Duration = std::time::Duration::from_millis(200);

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
            background_known: false,
            active_rows: Rc::from([]),
            recent_rows: Rc::from([]),
            older: Older::default(),
            sought: None,
            nearest,
            shown: false,
            toggle: None,
            trigger_focus: cx.focus_handle(),
            now: None,
            stopping: HashSet::new(),
            failure: None,
            opener: None,
            group_opener: None,
            group_chats: None,
            _group_chats: None,
            panel: None,
            bot_look: None,
            resuming: None,
            _background_task: None,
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
            bars.follow_background(cx);
        }
        bars
    }

    pub(crate) fn pause_background(&mut self) {
        self._background_follow = None;
        self._background_task = None;
    }

    pub(crate) fn resume_background(&mut self, cx: &mut Context<Self>) {
        self.resuming = Some(Resuming::default());
        self.follow_background(cx);
    }

    pub(crate) fn activity_read(&self) -> ActivityRead {
        match &self.resuming {
            Some(read) if read.failed => ActivityRead::Failed,
            Some(read) if read.background.is_none() || !read.waiting.is_empty() => ActivityRead::Waiting,
            _ => ActivityRead::Ready,
        }
    }

    pub(crate) fn show_background(&mut self, cx: &mut Context<Self>) {
        let Some(read) = self.resuming.take() else { return };
        if let Some(update) = read.background {
            self.take_background_update(update, cx);
        }
        if let Some(context) = read.context {
            self.show_context(context);
        }
        // The card applies the held sections in its existing observer.
        cx.notify();
    }

    fn feed_ended(&mut self, cx: &mut Context<Self>) {
        if let Some(read) = &mut self.resuming {
            read.failed = true;
            cx.notify();
        }
    }

    fn follow_background(&mut self, cx: &mut Context<Self>) {
        // What runs for it, now and as the box says it changes (one past the counts' limit too).
        let follow = self.client.follow_session_background(&self.session);
        let updates = follow.updates().clone();
        self._background_follow = Some(follow);
        self._background_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this.update(cx, |this, cx| this.take_background_update(update, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |bars, cx| bars.feed_ended(cx));
        }));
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
            } else if !shown && let Some(read) = &mut self.resuming {
                read.waiting.clear();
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

    pub(crate) fn set_group_chats(&mut self, chats: Entity<GroupChats>, opener: GroupChatOpener, cx: &mut Context<Self>) {
        self._group_chats = Some(cx.observe(&chats, |_, _, cx| cx.notify()));
        self.group_chats = Some((chats, opener));
        cx.notify();
    }

    /// What goes on now in a group chat; none where that isn't known, or may no longer be so.
    pub(crate) fn group_chat(&self, chat: &Reference, cx: &App) -> Option<GroupChatSummary> {
        let chats = self.group_chats.as_ref()?.0.read(cx);
        let list = chats.list.as_ref().filter(|_| chats.problem.is_none())?;
        list.group_chats.iter().find(|each| each.group_chat == *chat).cloned()
    }

    pub(crate) fn open_group_chat(&self, chat: &Reference, window: &mut Window, cx: &mut App) {
        if let Some((_, opener)) = self.group_chats.clone() {
            let chat = chat.clone();
            window.defer(cx, move |window, cx| opener(&chat, window, cx));
        }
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

    /// The clock its rows count from (tests and shots); the app's own otherwise.
    pub(crate) fn set_now(&mut self, now: f64) {
        self.now = Some(now);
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

    fn take_background_update(&mut self, update: Followed<Background>, cx: &mut Context<Self>) {
        if let Some(read) = &mut self.resuming {
            read.failed |= matches!(update, Followed::Failed(_));
            read.background = Some(update);
            cx.notify();
            return;
        }
        match update {
            Followed::Now(background) => self.show_activity(background, cx),
            // (What it said last stays: the line tries again by itself.)
            Followed::Failed(_) => {
                self.background_heard = true;
                self.background_failed = true;
                cx.notify();
            }
        }
    }

    /// What runs for it besides its turn, as its box said: drawn as it's said.
    pub fn take_background(&mut self, background: Background, cx: &mut Context<Self>) {
        self.take_background_update(Followed::Now(background), cx);
    }

    fn show_activity(&mut self, background: Background, cx: &mut Context<Self>) {
        self.background_heard = true;
        self.background_known = true;
        self.background_failed = false;
        if self.background != background {
            self.older.heard(&self.background.finished, &background.finished);
            // (You came to it again: those read before then aren't new any more.)
            let since = |background: &Background| background.activity.as_ref().map_or(0, |activity| activity.ended_since_visit);
            if since(&background) < since(&self.background) {
                self.older.start_over();
            }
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

    /// A session or a subagent under it waits on you.
    fn waits_on_you(&self) -> bool {
        !self.background_failed && self.activity().is_some_and(|activity| activity.sessions.iter().any(|row| row.state == WorkState::Asking))
    }

    /// Now, for the times its box doesn't word.
    fn now(&self) -> f64 {
        self.now.unwrap_or_else(crate::time::now_ms)
    }

    /// Its rows, as its feed lists them: the sessions at work and those last seen at work on a
    /// computer that can't be reached now (not its subagents: they're counted apart), and its
    /// bot's that ended, the older ones read after them.
    fn rebuild_sessions(&mut self) {
        let activity = self.activity();
        let active: Vec<SessionRow> = activity.into_iter().flat_map(|activity| &activity.sessions)
            .filter(|row| !row.subagent).map(SessionRow::from_activity)
            .chain(activity.into_iter().flat_map(|activity| &activity.last_seen_sessions).filter(|seen| !seen.row.subagent).map(|seen| SessionRow::away(&seen.row)))
            .collect();
        // (An older one may be at work again since.)
        let at_work: HashSet<&str> = active.iter().map(|row| row.id.as_str()).collect();
        let mut recent: Vec<SessionRow> = self.older.after(&self.background.finished).filter(|row| !at_work.contains(row.session.as_str())).map(SessionRow::from_work).collect();
        if let Some((_, sought)) = &self.sought {
            let listed: HashSet<String> = recent.iter().map(|row| row.id.clone()).collect();
            recent.extend(sought.after(&[]).filter(|row| !listed.contains(&row.session) && !at_work.contains(row.session.as_str())).map(SessionRow::from_work));
        }
        self.active_rows = active.into();
        self.recent_rows = recent.into();
    }

    /// How many of its sessions ended, and whether its box may leave some out of that (one from
    /// before the rest could be read says only of its latest).
    fn ended(&self) -> (usize, bool) {
        (self.background.ended(self.now()), self.background.finished.len() >= FINISHED_FIRST && !self.client.advertises(PAGES))
    }

    /// How many ended since you last looked at the bot, whether they're read or not.
    fn since_visit(&self) -> usize {
        self.activity().map_or(0, |activity| activity.ended_since_visit)
    }

    /// What reads the rest of those its list shows: a search's, or all of them.
    fn older_shown(&self) -> &Older<WorkSession> {
        self.sought.as_ref().map_or(&self.older, |(_, sought)| sought)
    }

    /// Whether there are ended sessions its list shows none of yet.
    fn is_more_older(&self) -> bool {
        self.client.advertises(PAGES) && self.older.is_more(self.ended().0, self.background.finished.len()) && self.sought.as_ref().is_none_or(|(_, sought)| sought.is_more(1, 0))
    }

    /// Its list opens: what's older is read anew, and nothing is searched for.
    fn start_older(&mut self, cx: &mut Context<Self>) {
        self.older.start_over();
        self.sought = None;
        self.rebuild_sessions();
        cx.notify();
    }

    /// Looks for `words` in its sessions' titles: those read are looked through where they are,
    /// the rest on its box. False where they're what it's looking for already.
    fn seek(&mut self, words: String, cx: &mut Context<Self>) -> bool {
        if self.sought.as_ref().map_or("", |(sought, _)| sought) == words {
            return false;
        }
        // (What an earlier search asked for is left when it comes.)
        self.sought = None;
        if !words.is_empty() && self.is_more_older() {
            let mut sought = Older::default();
            let (read, _) = sought.begin(&[]);
            self.sought = Some((words.clone(), sought));
            let wait = if self.live { SEEK_WAITS } else { std::time::Duration::ZERO };
            self.tasks.retain(|task| !task.is_ready());
            self.tasks.push(cx.spawn(async move |this, cx| {
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
                this.update(cx, |this, cx| {
                    if this.sought.as_ref().is_some_and(|(sought, older)| *sought == words && older.is_latest(read)) {
                        this.read_older(cx);
                    }
                }).ok();
            }));
        }
        self.rebuild_sessions();
        cx.notify();
        true
    }

    /// Reads the next of the ended sessions its list shows.
    fn read_older(&mut self, cx: &mut Context<Self>) {
        let last = self.older.last(&self.background.finished);
        let (words, (read, before)) = match &mut self.sought {
            Some((words, sought)) => {
                let (read, before) = sought.begin(&[]);
                // (A search goes on from what's read already.)
                (Some(words.clone()), (read, before.or(last)))
            }
            None => (None, self.older.begin(&self.background.finished)),
        };
        let (client, session, find) = (self.client.clone(), self.session.clone(), words.clone());
        self.spawn(cx, move || client.finished_sessions(&session, before.as_ref(), find.as_deref()), move |this, page, cx| {
            let page = page.ok().map(|page| (page.finished, page.more));
            match (&mut this.sought, words) {
                (Some((sought, older)), Some(words)) if *sought == words => older.take(read, page),
                (_, None) => this.older.take(read, page),
                _ => return,
            }
            this.rebuild_sessions();
            cx.notify();
        });
        cx.notify();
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
            // Opening the column already requested the context for this return.
            if self.shown && self.resuming.is_none() && crate::activity_sections::shown(Section::Context, cx) {
                self.read_context(cx);
            }
        }
    }

    /// Reads how full its context is now, as its box says (where it fails, the last known stays).
    fn read_context(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = &mut self.resuming {
            pending.waiting.insert(Section::Context);
        }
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
            if let Some(pending) = &mut this.resuming {
                pending.waiting.remove(&Section::Context);
                pending.failed |= result.is_err();
                pending.context = Some(result);
            } else {
                this.show_context(result);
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

    fn show_context(&mut self, result: kuvo_box::Result<(BoxClient, SessionContext)>) {
        self.context_heard = true;
        if let Ok((owner, context)) = result {
            self.take_context(owner, context);
        } else {
            self.summarize = None;
        }
    }

    fn take_context(&mut self, owner: BoxClient, context: SessionContext) {
        // A setting saved while the window was returning supersedes that read.
        if let Some(pending) = &mut self.resuming {
            pending.waiting.remove(&Section::Context);
            pending.context = None;
        }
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
        #[cfg(feature = "stand-in")]
        if !self.live { self.read_at_once(cx); }
        cx.notify();
    }

}

/// What's known of something the card follows.
enum Heard<T> {
    /// Not read yet.
    Not,
    Now(T),
    /// It couldn't be read, and nothing was before.
    Failed,
    /// Its box has no such thing (an older Kuvo).
    Never,
}

impl<T> Heard<T> {
    fn take(&mut self, update: Followed<T>) {
        match update {
            Followed::Now(now) => *self = Self::Now(now),
            // (What was read last stays: the feed tries again by itself.)
            Followed::Failed(_) if matches!(self, Self::Now(_)) => {}
            Followed::Failed(error) if error.status() == Some(404) || matches!(error, kuvo_box::Error::NotFound) => *self = Self::Never,
            Followed::Failed(_) => *self = Self::Failed,
        }
    }

    fn now(&self) -> Option<&T> {
        if let Self::Now(now) = self { Some(now) } else { None }
    }

    fn is_waiting(&self) -> bool {
        matches!(self, Self::Not)
    }
}

/// A session's row in the card and in its list.
#[derive(Clone)]
struct SessionRow {
    id: String,
    title: String,
    state: WorkState,
    standing: Standing,
    /// Its list among those that ended, and when it did (ms).
    group: EndedGroup,
    ended: f64,
    /// How long it has been at work, or since it ended, as its box words it: "12m".
    short: Option<String>,
    provider: Option<String>,
    computer: Option<String>,
}

impl SessionRow {
    fn from_activity(row: &ActivitySession) -> Self {
        Self {
            id: row.session.clone(),
            title: row.title.clone(),
            state: row.state,
            standing: if row.state == WorkState::Asking { Standing::Waiting } else { Standing::Working },
            group: EndedGroup::Earlier,
            ended: 0.,
            short: row.since_short.clone(),
            provider: row.provider.clone(),
            computer: row.computer.clone(),
        }
    }

    /// At work when its computer was last heard from, which can't be reached now.
    fn away(row: &ActivitySession) -> Self {
        Self { standing: Standing::Away, short: None, ..Self::from_activity(row) }
    }

    fn from_work(session: &WorkSession) -> Self {
        Self {
            id: session.session.clone(),
            title: session.title.clone().unwrap_or_else(|| "Session".into()),
            state: session.state,
            standing: if session.group() == EndedGroup::Failed { Standing::Failed } else { Standing::Ended },
            group: session.group(),
            ended: session.ended.unwrap_or_default(),
            short: session.ended_short.clone(),
            provider: session.provider.clone(),
            computer: None,
        }
    }

    /// Its box says nothing of it any more: it ended, how isn't known.
    fn gone(self) -> Self {
        Self { state: WorkState::Other, standing: Standing::Ended, short: None, ..self }
    }

    fn standing(&self) -> Standing {
        self.standing
    }
}

/// Draws the box's provider mark. The historical raw provider aliases are accepted for older
/// Activity feeds that already carried a provider field, never inferred from models or accounts.
/// Use the same service icons as the usage rings (Claude, Codex/ChatGPT, Antigravity/Gemini,
/// Grok Build, etc.).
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

impl Focusable for WorkBars {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.trigger_focus.clone()
    }
}

impl Render for WorkBars {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // (Something waits on you, or runs: a dot on the button, while the column that shows it is
        // closed.)
        let marked = if self.waits_on_you() {
            Some((Dot::NeedsYou, "conversation-activity-waiting"))
        } else if self.is_running() {
            Some((Dot::AtWork, "conversation-activity-running"))
        } else {
            None
        };
        let what = marked.map_or_else(|| "Activity".to_owned(), |(dot, _)| format!("Activity · {}", dot.words()));
        let dot = marked.filter(|_| !self.shown).map(|(dot, selector)| {
            div().absolute().top(px(2.)).right(px(2.)).debug_selector(move || selector.into()).child(dot.small(cx))
        });
        let toggle = self.toggle.clone();
        let button = Button::icon_only("conversation-activity-button", IconName::Activity, what)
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

/// The Activity column's width beside the chat, as it opens, and the narrowest it gives way to
/// before the chat goes under its own narrowest (the room it's given as the sidebar and the side
/// panel are fitted).
pub const COLUMN_WIDTH: Pixels = px(340.);
pub const COLUMN_NARROWEST: Pixels = px(280.);
/// Narrower than this, the card's lines say "2 waiting" for "2 waiting on you".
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{Replies, StandIn};
    use serde_json::json;

    #[test]
    fn a_picture_is_what_its_box_puts_among_the_pictures() {
        let row = |shelf: &str| serde_json::from_value::<Artifact>(json!({ "id": "o1", "path": "/tmp/sales.csv", "name": "sales.csv", "kind": "document",
            "shelf": shelf, "type": "text/csv", "latest": { "n": 1 } })).unwrap();
        assert!(is_picture(&row("images")) && !is_picture(&row("data")));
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
                    ], "lastSeenSessions": [{ "session": "ses_far", "title": "Out of reach", "state": "working", "computer": "key_far", "lastSeen": 5. }]
                }})).unwrap();
                bars.take_background(background.clone(), cx);
                let first = bars.active_rows.clone();
                assert_eq!(first.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["ses_signup", "ses_cms", "ses_extra", "ses_far"]);
                assert_eq!(first.iter().map(|row| row.standing).collect::<Vec<_>>(), [Standing::Working, Standing::Waiting, Standing::Working, Standing::Away], "one out of reach is there, never taken for ended");
                assert_eq!(bars.recent_rows.iter().map(|row| (row.id.as_str(), row.state)).collect::<Vec<_>>(), [("ses_dark", WorkState::Failed)]);
                assert!(bars.waits_on_you());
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
