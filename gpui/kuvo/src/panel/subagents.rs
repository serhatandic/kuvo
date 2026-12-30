//! The Subagents tab: the conversation's subagents, those at work and those done, as the box lists
//! them (`kuvo/work/subagents/<session>`, followed); one opens in the tab to its own conversation,
//! read as it goes (with a way back to the list).

use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::background::PAGES;
use kuvo_box::follow::{Follow, Followed, Timing};
use kuvo_box::subagents::{DONE_FIRST, Done, Ended, Subagents};
use kuvo_box::{BoxClient, ConversationUpdate};
use kuvo_ui::selection::SelectionState;
use kuvo_ui::popover::ROW_SIDE;
use kuvo_ui::{ActiveTheme, Button, ButtonSize, IconName, NavRow, SectionHeader, StyledType, TypeSize, theme::space};

use crate::dots::Dot;
use crate::entries::{self, Around, Entry, Fold};
use crate::older::Older;

use super::{Load, run};

/// What the Subagents tab asks of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubagentsEvent {
    /// Open a subagent's conversation in the window, to talk to it.
    OpenConversation(String),
}

/// Whether `list`'s box may leave some of those done out of its number (one from before the rest could
/// be read says only of its latest).
pub(crate) fn is_cut(list: &Subagents, client: &BoxClient) -> bool {
    list.done.len() >= DONE_FIRST && !client.advertises(PAGES)
}

pub struct SubagentsView {
    client: BoxClient,
    live: bool,
    session: String,
    list: Load<Subagents>,
    /// Those done before the ones its box lists, as far as they've been read.
    older: Older<Done>,
    _older: Option<Task<()>>,
    scroll: gpui::ScrollHandle,
    done_rows: kuvo_ui::long_list::LongList,
    /// The subagent open in the tab, and its conversation.
    opened: Option<(String, Entity<Transcript>)>,
    on_screen: bool,
    focus: FocusHandle,
    hide: Option<Task<()>>,
    _follow: Option<Follow<Followed<Subagents>>>,
    _task: Option<Task<()>>,
}

impl EventEmitter<SubagentsEvent> for SubagentsView {}

impl SubagentsView {
    pub fn new(client: BoxClient, live: bool, session: String, cx: &mut Context<Self>) -> SubagentsView {
        SubagentsView { client, live, session, list: Load::Loading, older: Older::default(), _older: None, scroll: gpui::ScrollHandle::new(), done_rows: Default::default(), opened: None, on_screen: false, focus: cx.focus_handle(), hide: None, _follow: None, _task: None }
    }

    pub fn list(&self) -> &Load<Subagents> {
        &self.list
    }

    /// The subagent open, by its session.
    pub fn opened(&self) -> Option<&str> {
        self.opened.as_ref().map(|(session, _)| session.as_str())
    }

    /// Whether it's the tab on screen: followed while it is (the app), read as it shows (tests).
    pub fn set_shown(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        if self.on_screen == on_screen {
            return;
        }
        self.on_screen = on_screen;
        if self.live {
            if !on_screen {
                let wait = cx.background_executor().timer(crate::conversation::HIDE_AFTER);
                self.hide = Some(cx.spawn(async move |this, cx| {
                    wait.await;
                    this.update(cx, |this, cx| {
                        this._follow = None;
                        this._task = None;
                        if let Some((_, transcript)) = &this.opened {
                            transcript.update(cx, |view, cx| view.set_shown(false, cx));
                        }
                    }).ok();
                }));
                return;
            }
            self.hide = None;
            if self._follow.is_some() { return; }
        }
        if let Some((_, transcript)) = &self.opened {
            transcript.update(cx, |transcript, cx| transcript.set_shown(on_screen, cx));
        }
        if !on_screen {
            return;
        }
        if !self.live {
            let (client, session) = (self.client.clone(), self.session.clone());
            run(self, false, cx, move || client.subagents(&session), |this, read, cx| this.take(read.map_err(|error| error.to_string()), cx));
            return;
        }
        let follow = self.client.follow_subagents(&self.session);
        let updates = follow.updates().clone();
        self._follow = Some(follow);
        self._task = Some(cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let taken = this.update(cx, |this, cx| match update {
                    Followed::Now(list) => this.take(Ok(list), cx),
                    Followed::Failed(error) => this.take(Err(error.to_string()), cx),
                });
                if taken.is_err() {
                    break;
                }
            }
        }));
    }

    /// Read again where it couldn't be (its computer is back: woken).
    pub(crate) fn retry_unread(&mut self, cx: &mut Context<Self>) {
        if !self.on_screen {
            return;
        }
        if let Some((_, transcript)) = self.opened.clone() {
            transcript.update(cx, |transcript, cx| transcript.retry_unread(cx));
        }
        if self.list.ready().is_some() {
            return;
        }
        self.list = Load::Loading;
        self._follow = None;
        self._task = None;
        self.on_screen = false;
        self.set_shown(true, cx);
        cx.notify();
    }

    /// Whether what its tab is on was read: the subagent open, else the list.
    pub(crate) fn has_read(&self, cx: &App) -> bool {
        match &self.opened {
            Some((_, transcript)) => transcript.read(cx).read.ready().is_some(),
            None => self.list.ready().is_some(),
        }
    }

    fn take(&mut self, read: Result<Subagents, String>, cx: &mut Context<Self>) {
        match read {
            Ok(list) => {
                self.older.heard(self.list.ready().map(|was| was.done.as_slice()).unwrap_or_default(), &list.done);
                self.list = Load::Ready(list);
            }
            Err(why) if self.list.ready().is_none() => self.list = Load::Failed(why),
            Err(_) => {}
        }
        cx.notify();
    }

    /// Scrolled to the end of the list; `hold`: its older ones being read, held so.
    #[cfg(feature = "stand-in")]
    pub fn show_end(&mut self, hold: bool, cx: &mut Context<Self>) {
        if let Some(list) = self.list.ready().filter(|_| hold) {
            self.older.begin(&list.done);
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Whether there are some done that aren't listed yet.
    fn is_more(&self, list: &Subagents) -> bool {
        self.client.advertises(PAGES) && self.older.is_more(list.all_done(), list.done.len())
    }

    /// Reads the next of those done.
    fn read_older(&mut self, cx: &mut Context<Self>) {
        let Some(list) = self.list.ready().filter(|list| self.is_more(list) && !self.older.reading) else { return };
        let (read, before) = self.older.begin(&list.done);
        let (client, session) = (self.client.clone(), self.session.clone());
        let task = cx.background_executor().spawn(async move { client.subagents_done(&session, before.as_ref()) });
        self._older = Some(cx.spawn(async move |this, cx| {
            let page = task.await;
            this.update(cx, |this, cx| {
                this.older.take(read, page.ok().map(|page| (page.done, page.more)));
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    /// Opens a subagent's conversation in the tab.
    pub fn open(&mut self, session: &str, cx: &mut Context<Self>) {
        let (client, live, on_screen) = (self.client.clone(), self.live, self.on_screen);
        let transcript = cx.new(|cx| Transcript::new(client, live, session.to_owned(), cx));
        transcript.update(cx, |transcript, cx| transcript.set_shown(on_screen, cx));
        self.opened = Some((session.to_owned(), transcript));
        cx.notify();
    }

    /// Back to the list.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.opened = None;
        cx.notify();
    }

    fn row(&self, id: String, title: &str, trailing: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let surface = cx.theme().colors.surface;
        let opened = id.clone();
        let selector = format!("subagent-{id}");
        let row = NavRow::new(SharedString::from(selector.clone()), if title.trim().is_empty() { "Subagent".to_owned() } else { title.to_owned() })
            .icon(IconName::Bot)
            .trailing(trailing)
            .surface(surface)
            .on_click(cx.listener(move |this, _, _, cx| this.open(&opened, cx)));
        div().debug_selector(move || selector).child(row).into_any_element()
    }

    fn heading(title: &'static str, count: String) -> AnyElement {
        let selector = format!("subagents-{title}-{count}");
        div().debug_selector(move || selector).child(SectionHeader::new(SharedString::from(format!("subagents-{title}")), title).count(count)).into_any_element()
    }

    fn listed(&self, list: &Subagents, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let active: Vec<AnyElement> = list
            .active
            .iter()
            .map(|active| {
                let dot = if active.asking { Dot::NeedsYou } else { Dot::AtWork };
                let trailing = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space::S1_5)
                    .text_ui(TypeSize::Caption)
                    .text_color(if active.asking { c.warning_text } else { c.text_faint })
                    .child(dot.row(cx))
                    .child(div().debug_selector(move || format!("subagent-said-{}", dot.words())).child(dot.words()))
                    .into_any_element();
                self.row(active.session.clone(), &active.title, trailing, cx)
            })
            .collect();
        // (An older one may be at work again since.)
        let at_work: HashSet<&str> = list.active.iter().map(|active| active.session.as_str()).collect();
        let ended: Vec<&Done> = self.older.after(&list.done).filter(|done| !at_work.contains(done.session.as_str())).collect();
        let done = self.done_rows.rows(&self.scroll, ended.len(), |at| {
                let done = ended[at];
                let (word, color) = match done.state {
                    Ended::Failed => (Some("Failed"), c.danger),
                    Ended::Stopped => (Some("Stopped"), c.text_faint),
                    _ => (None, c.text_faint),
                };
                let trailing = div()
                    .flex()
                    .flex_none()
                    .gap(space::S1_5)
                    .text_ui(TypeSize::Caption)
                    .children(word.map(|word| div().text_color(color).child(word)))
                    .children(done.ended_short.clone().map(|ended| div().text_color(c.text_faint).child(ended)))
                    .into_any_element();
                self.row(done.session.clone(), &done.title, trailing, cx)
        });
        let (active_count, done_count, cut) = (active.len(), list.all_done(), is_cut(list, &self.client));
        div()
            .id("subagents-list")
            .debug_selector(|| "subagents-list".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(space::S3)
            .pb(space::S3)
            .child(Self::heading("Active", active_count.to_string()))
            .when(active.is_empty(), |d| d.child(kuvo_ui::Empty::new("subagents-none-active", "No subagents at work now.").dense()))
            .children(active)
            .when(done_count > 0, |d| d.child(div().mt(space::S3).child(Self::heading("Done", format!("{done_count}{}", if cut { "+" } else { "" })))).children(done))
            .when(self.is_more(list), |d| {
                let failed = self.older.failed.then_some("Couldn’t load older subagents");
                d.child(crate::older::foot("subagents", format!("{} of {done_count}", ended.len()), self.older.reading, failed, cx.listener(|this, _, _, cx| this.read_older(cx)), cx))
            })
            // COMPAT(2027-03-22): an older box lists only its latest. Goes with the app's other old-box fallbacks.
            .when(cut, |d| {
                d.child(div().debug_selector(|| "subagents-cut".into()).px(ROW_SIDE).py(space::S1).text_ui(TypeSize::Caption).text_color(c.text_muted)
                    .child("The latest 100. Older ones show once Kuvo there is updated."))
            })
            .into_any_element()
    }

    fn detail(&self, session: &str, transcript: &Entity<Transcript>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (title, named) = self.list.ready().and_then(|list| list.find(session))
            .or_else(|| self.older.after(&[]).find(|done| done.session == session).map(|done| (done.title.as_str(), done.model.as_deref())))
            .map(|(title, model)| (title.to_owned(), model.map(str::to_owned))).unwrap_or_default();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space::S1_5)
                    .h(px(38.))
                    .pl(space::S2)
                    .pr(space::S3)
                    .border_b_1()
                    .border_color(c.border)
                    .child(Button::icon_only("subagent-back", IconName::ArrowLeft, "Back to Subagents").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.back(cx))))
                    .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().child(if title.is_empty() { "Subagent".to_owned() } else { title }))
                    .children(named.map(|named| div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(named)))
                    .child({
                        let session = session.to_owned();
                        Button::new("subagent-open", "Open")
                            .ghost()
                            .size(ButtonSize::Small)
                            .icon_after(IconName::External)
                            .tooltip("Open its conversation, to talk to it")
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SubagentsEvent::OpenConversation(session.clone()))))
                    }),
            )
            .child(div().flex().flex_col().flex_1().min_h_0().child(transcript.clone()))
            .into_any_element()
    }
}

impl Focusable for SubagentsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SubagentsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // (Scrolled to the end, more of it shows, unless that just failed.)
        if self.opened.is_none() && !self.older.failed && kuvo_ui::long_list::is_near_end(&self.scroll) {
            self.read_older(cx);
        }
        let body = match (&self.opened, &self.list) {
            (Some((session, transcript)), _) => self.detail(&session.clone(), &transcript.clone(), cx),
            (None, Load::Loading) => kuvo_ui::small::LoadingLabel::new("subagents-loading", "Reading…").fill().into_any_element(),
            (None, Load::Failed(why)) => kuvo_ui::CouldntLoad::new("subagents-failed", "Couldn’t Read the Subagents").then(why.clone()).quiet().into_any_element(),
            (None, Load::Ready(list)) => {
                let list = list.clone();
                self.listed(&list, cx)
            }
        };
        div().track_focus(&self.focus).size_full().flex().flex_col().child(body)
    }
}

/// The most of a subagent's rows its tab draws: its latest.
const ROWS_MOST: usize = 200;

/// A subagent's conversation, read-only, drawn as a conversation draws its rows.
pub struct Transcript {
    client: BoxClient,
    live: bool,
    session: String,
    entries: Rc<Vec<Entry>>,
    /// What's under each of them.
    nexts: Vec<entries::Next>,
    read: Load<()>,
    open: HashSet<Fold>,
    outputs: crate::conversation::command_output::Outputs,
    scroll: gpui::ScrollHandle,
    selection: SelectionState,
    on_screen: bool,
    _follow: Option<Follow<ConversationUpdate>>,
    _task: Option<Task<()>>,
}

impl Transcript {
    pub fn new(client: BoxClient, live: bool, session: String, _cx: &mut Context<Self>) -> Transcript {
        Transcript { client, live, session, entries: Rc::default(), nexts: Vec::new(), read: Load::Loading, open: HashSet::new(), outputs: Default::default(), scroll: gpui::ScrollHandle::new(), selection: SelectionState::new(), on_screen: false, _follow: None, _task: None }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn set_shown(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        if self.on_screen == on_screen {
            return;
        }
        self.on_screen = on_screen;
        self.follow_outputs(cx);
        if let Some(follow) = &self._follow {
            follow.set_visible(on_screen);
            return;
        }
        if !on_screen {
            return;
        }
        if !self.live {
            // (Read at once, as the window reads a conversation in tests and shots.)
            #[cfg(feature = "stand-in")]
            {
                let read = match crate::conversation::read_now(&self.client, &self.session) {
                    Ok(conversation) => ConversationUpdate::Conversation(conversation),
                    Err(error) => ConversationUpdate::Failed(error),
                };
                self.take(read, cx);
            }
            return;
        }
        let follow = self.client.clone().folded_commands().follow_conversation(&self.session, Timing::default());
        let updates = follow.updates().clone();
        self._follow = Some(follow);
        self._task = Some(cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                if this.update(cx, |this, cx| this.take(update, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Read again where it couldn't be (its computer is back: woken).
    pub(crate) fn retry_unread(&mut self, cx: &mut Context<Self>) {
        if self.read.ready().is_some() || !self.on_screen {
            return;
        }
        self.read = Load::Loading;
        self._follow = None;
        self._task = None;
        self.on_screen = false;
        self.set_shown(true, cx);
        cx.notify();
    }

    fn take(&mut self, update: ConversationUpdate, cx: &mut Context<Self>) {
        match update {
            ConversationUpdate::Conversation(conversation) => {
                let (entries, _) = entries::entries(conversation);
                let nothing = HashSet::new();
                self.nexts = entries::session_rows(&entries, |ix| entries::shows_line(&entries[ix], &nothing, false, false));
                self.entries = Rc::new(entries);
                self.follow_outputs(cx);
                self.read = Load::Ready(());
                self.scroll.scroll_to_bottom();
            }
            ConversationUpdate::Failed(error) if self.read.ready().is_none() => self.read = Load::Failed(error.to_string()),
            ConversationUpdate::Gone(refusal) => self.read = Load::Failed(refusal.message),
            _ => {}
        }
        cx.notify();
    }

    fn follow_outputs(&mut self, cx: &mut Context<Self>) {
        let entries = Rc::make_mut(&mut self.entries);
        if !self.on_screen || !self.live {
            self.outputs.clear(entries);
            return;
        }
        let start = entries.len().saturating_sub(ROWS_MOST);
        self.outputs.show(&self.client, &self.session, &self.open, &mut entries[start..], cx,
            |view, key, text| {
                let entries = Rc::make_mut(&mut view.entries);
                view.outputs.update(entries, key, text);
            });
    }

    fn row(&self, ix: usize, view: &Entity<Transcript>, cx: &App) -> AnyElement {
        let Some(entry) = self.entries.get(ix) else { return div().into_any_element() };
        let weak = view.downgrade();
        let toggle = move |fold: Fold, cx: &mut App| {
            weak.update(cx, |this, cx| {
                if !this.open.remove(&fold) {
                    this.open.insert(fold);
                }
                this.follow_outputs(cx);
                cx.notify();
            })
            .ok();
        };
        let mut around = Around::none();
        around.next = self.nexts.get(ix).copied().unwrap_or_default();
        entries::render(ix, entry, &self.open, toggle, div().into_any_element(), &around, &self.selection, &crate::pictures::Looks::none(), None, cx)
    }
}

impl Render for Transcript {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let body = match &self.read {
            Load::Loading => kuvo_ui::small::LoadingLabel::new("transcript-loading", "Reading…").fill().into_any_element(),
            Load::Failed(why) => kuvo_ui::CouldntLoad::new("subagent-failed", "Couldn’t Read This Subagent").then(why.clone()).quiet().into_any_element(),
            Load::Ready(()) if self.entries.is_empty() => kuvo_ui::Empty::new("transcript-empty", "Nothing Here Yet").then("It hasn’t said anything yet.").quiet().into_any_element(),
            // (The latest rows; what came before is in its conversation, a click on Open away.)
            Load::Ready(()) => {
                let start = self.entries.len().saturating_sub(ROWS_MOST);
                let rows: Vec<AnyElement> = (start..self.entries.len()).map(|ix| self.row(ix, &view, cx)).collect();
                div().id("transcript-rows").track_scroll(&self.scroll).size_full().overflow_y_scroll().pt(space::S3).children(rows).into_any_element()
            }
        };
        div().debug_selector(|| "subagent-transcript".into()).size_full().flex().flex_col().child(body)
    }
}
