//! Group chats in Bots. Only selection, drafts and display state live here. The
//! opening computer supplies the roster, floor, result and every action.
use crate::areas::Reading;
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Pixels, SharedString, Subscription, Task, Window, div, prelude::*,
    px,
};
use kuvo_box::{BoxClient, Result, group_chats::*};
use kuvo_ui::{
    ActiveTheme, AvatarFrame, Button, ButtonSize, CouldntLoad, Empty, Icon, IconName as I, IconSize, ListHeader, LoadingLabel, Notice,
    OptionCard, OptionMark, SearchField, StyledType, TextField, TextFieldEvent, Tone, TypeSize as T, option_list, bot::{Look, Material, Moment, Shape, StagedFace}, theme::space::*, LineStage, LineWords, Worker, WorkingLine,
};
use std::collections::{HashMap, HashSet};

pub mod avatars;
mod moments;
mod chat;
mod create;
mod projection;
mod transcript;
use chat::Chat;

pub(crate) const NEW: &str = "new-group-chat";
pub(crate) fn key(group_chat: &Reference) -> String {
    format!("group_chat:{}:{}", group_chat.id, group_chat.host)
}
pub(crate) fn reference(key: &str) -> Option<Reference> {
    let (id, host) = key.strip_prefix("group_chat:")?.split_once(':')?;
    Some(Reference {
        id: id.into(),
        host: host.into(),
    })
}
pub(crate) fn is_group_chat(key: &str) -> bool {
    key == NEW || reference(key).is_some()
}
/// The group chat of 0.7.2 that `key` picks, by its id: a notice, a row in a conversation or the place kept
/// from before the update still names it. The list says where it is now ([`GroupChats::earlier`]).
// COMPAT(2027-03-11): with the box's `old_groups`.
pub(crate) fn earlier_id(key: &str) -> Option<&str> {
    key.strip_prefix("group:")
}

pub(crate) enum Event {
    Pick(String),
    Back,
    /// Open a member's own conversation: one made for the chat is in no list of sessions.
    Session(String),
}

pub(crate) enum ListProblem {
    Refreshing,
    Failed(kuvo_box::Error),
}

pub(crate) struct GroupChats {
    client: BoxClient,
    live: bool,
    on_screen: bool,
    selected: Option<String>,
    focus: FocusHandle,
    pub list: Option<GroupChatList>,
    pub wake: u64,
    pub problem: Option<ListProblem>,
    listing: Option<Task<()>>,
    form: create::Form,
    chats: HashMap<String, Entity<Chat>>,
    active: Option<Entity<Chat>>,
    /// Those deleted here since Kuvo started.
    deleted: HashSet<String>,
    links: Vec<Subscription>,
}

impl EventEmitter<Event> for GroupChats {}
impl EventEmitter<Event> for Chat {}
impl Focusable for GroupChats {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.active.as_ref().map(|v| v.focus_handle(cx)).unwrap_or_else(|| self.focus.clone())
    }
}
impl GroupChats {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        Self {
            client,
            live,
            on_screen: false,
            selected: None,
            focus: cx.focus_handle(),
            list: None,
            wake: 0,
            problem: None,
            listing: None,
            form: Default::default(),
            chats: HashMap::new(),
            active: None,
            deleted: HashSet::new(),
            links: vec![],
        }
    }
    pub fn title(&self, cx: &App) -> Option<String> {
        self.active.as_ref()?.read(cx).title(cx)
    }
    /// What picks the group chat that was `old` in 0.7.2: none where the list isn't read yet, or doesn't have it.
    pub(crate) fn earlier(&self, old: &str) -> Option<String> {
        let id = GroupChatId::of_earlier(old)?;
        let chats = &self.list.as_ref()?.group_chats;
        chats.iter().find(|chat| chat.group_chat.id == id.as_str()).map(|chat| key(&chat.group_chat))
    }
    /// The members' button for the title bar, with as many faces as there's room for and then with
    /// fewer, and whether the members are open under it.
    pub(crate) fn title_members(view: &Entity<Self>, area: &Entity<crate::areas::AreaView>, cx: &mut App) -> Option<(Vec<AnyElement>, bool)> {
        let chat = view.read(cx).active.clone()?;
        let detail = chat.read(cx).data.read(cx).detail.as_ref()?;
        let Reading::Ready(bots) = area.read(cx).bots() else { return None };
        let ways = avatars::participants(&detail.summary, bots);
        let c = &cx.theme().colors;
        let rest = if chat.read(cx).members_open() { c.surface.blend(c.selected) } else { c.surface };
        let behind = avatars::Behind { rest, hovered: rest.blend(c.hover), group: "group-chat-members".into() };
        let buttons = ways.into_iter().map(|places| {
            let faces = avatars::faces("members", places, &behind, cx);
            chat.update(cx, |v, cx| v.members(faces, cx))
        }).collect();
        Some((buttons, chat.read(cx).members_open()))
    }
    pub fn on_screen(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.on_screen == on {
            return;
        }
        self.on_screen = on;
        if let Some(chat) = &self.active {
            chat.update(cx, |chat, cx| chat.show(on, cx));
        }
        if on && self.client.advertises(FEATURE) && self.selected.as_deref() == Some(NEW) {
            self.candidates(cx);
        }
    }
    pub fn show(&mut self, selected: Option<&str>, cx: &mut Context<Self>) {
        let selected = selected.filter(|s| is_group_chat(s));
        if self.selected.as_deref() == selected {
            return;
        }
        self.selected = selected.map(str::to_owned);
        self.links.clear();
        if let Some(old) = self.active.take() {
            old.update(cx, |v, cx| v.show(false, cx));
        }
        self.chats.retain(|_, chat| chat.read(cx).keep(cx));
        if !self.client.advertises(FEATURE) {
            return;
        }
        if selected == Some(NEW) && (self.on_screen || !self.live) {
            self.candidates(cx);
        }
        if let Some((key, group_chat)) = selected.and_then(|key| Some((key, reference(key)?))) {
            let chat = self
                .chats
                .entry(key.into())
                .or_insert_with(|| cx.new(|cx| Chat::new(self.client.clone(), group_chat, self.live, cx)))
                .clone();
            self.links.push(cx.subscribe(&chat, |_, _, event: &Event, cx| {
                if let Event::Session(id) = event {
                    cx.emit(Event::Session(id.clone()));
                }
            }));
            self.links.push(cx.observe(&chat, |_, _, cx| cx.notify()));
            chat.update(cx, |v, cx| {
                v.computer = self.list.as_ref().and_then(|list| list.computers.first()).map(|c| c.name.clone());
                v.show(self.on_screen || !self.live, cx);
            });
            self.active = Some(chat);
        }
        cx.notify();
    }

    pub fn woke(&mut self, cx: &mut Context<Self>) {
        if !self.client.advertises(FEATURE) {
            return;
        }
        self.wake += 1;
        let selected = self.selected.clone();
        self.refresh(selected.as_deref(), false, cx);
        self.refresh(selected.as_deref(), true, cx);
        cx.notify();
    }

    // Negotiation finishes with the Bots read. Never subscribe on an older host.
    pub fn refresh(&mut self, selected: Option<&str>, reachable: bool, cx: &mut Context<Self>) {
        if !reachable || !self.client.advertises(FEATURE) {
            self.listing = None;
            if self.selected.as_deref() == Some(NEW) {
                self.form.disconnected();
            }
            if self.list.is_some() && self.problem.is_none() {
                self.problem = Some(ListProblem::Refreshing);
            }
            if let Some(chat) = &self.active {
                chat.update(cx, |v, cx| v.show(false, cx));
            }
            return;
        }
        if selected == Some(NEW) && self.selected.as_deref() == selected && self.form.needs_refresh() {
            self.candidates(cx);
        }
        if self.selected.as_deref() != selected.filter(|k| is_group_chat(k)) || (selected.and_then(reference).is_some() && self.active.is_none()) {
            self.selected = None;
            self.show(selected, cx);
        }
        if let Some(chat) = &self.active {
            chat.update(cx, |v, cx| v.show(self.on_screen || !self.live, cx));
        }
        if !self.live {
            self.listed(self.client.group_chats(), cx);
            // (Live, its own line says when it's gone.)
            if let Some((chat, key)) = self.active.clone().zip(self.selected.clone())
                && !self.list.as_ref().is_some_and(|list| list.group_chats.iter().any(|row| self::key(&row.group_chat) == key))
            {
                chat.read(cx).data.clone().update(cx, |data, cx| data.read(cx));
            }
            return;
        }
        if self.listing.is_some() {
            return;
        }
        let client = self.client.clone();
        self.listing = Some(cx.spawn(async move |this, cx| {
            loop {
                let feed = client.follow_group_chats();
                let mut sequence = None;
                loop {
                    match feed.next().await {
                        Ok(Some(list)) if sequence.is_none_or(|last: u64| list.sequence.as_u64() == last.checked_add(1)) => {
                            sequence = list.sequence.as_u64();
                            if this.update(cx, |v, cx| v.listed(Ok(list), cx)).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            this.update(cx, |v, cx| v.listed(Err(e), cx)).ok();
                            return;
                        }
                        _ => {
                            // The last list is no longer current, but a refresh isn't a failure.
                            if this.update(cx, |v, cx| {
                                v.problem = Some(ListProblem::Refreshing);
                                cx.notify();
                            }).is_err() {
                                return;
                            }
                            break;
                        }
                    }
                }
            }
        }));
    }
    /// Whether the open one's own computer says it isn't there: one that only left the list may be at a
    /// computer that's away, or be too long ago to be in its first page.
    fn open_gone(&self, cx: &App) -> bool {
        self.active.as_ref().is_some_and(|chat| chat.read(cx).data.read(cx).gone)
    }
    /// Whether `key` is a group chat there is: none where that isn't known.
    pub(crate) fn there(&self, key: &str, cx: &App) -> Option<bool> {
        let list = self.list.as_ref()?;
        if list.group_chats.iter().any(|chat| self::key(&chat.group_chat) == key) {
            return Some(true);
        }
        // (This computer lists all of its own.)
        let here = reference(key).is_some_and(|chat| list.computers.first().is_some_and(|here| here.key == chat.host));
        let gone = here || self.deleted.contains(key) || self.selected.as_deref() == Some(key) && self.open_gone(cx);
        gone.then_some(false)
    }
    /// The open one as its page has it, where the list doesn't.
    pub(crate) fn opened(&self, key: &str, cx: &App) -> Option<GroupChatSummary> {
        let data = self.active.as_ref().filter(|_| self.selected.as_deref() == Some(key))?.read(cx).data.read(cx);
        data.detail.as_ref().filter(|_| !data.gone).map(|detail| detail.summary.clone())
    }
    /// A deleted one's page and what was typed there.
    pub(crate) fn forget(&mut self, key: &str) {
        self.chats.remove(key);
        self.deleted.insert(key.to_owned());
    }
    fn listed(&mut self, answer: kuvo_box::Result<GroupChatList>, cx: &mut Context<Self>) {
        match answer {
            Ok(list) => {
                if let Some(chat) = &self.active {
                    chat.update(cx, |v, cx| {
                        v.computer = list.computers.first().map(|c| c.name.clone());
                        v.data.update(cx, |data, cx| {
                            if let Some(host) = list.computers.iter().find(|c| c.key == data.group_chat.host) {
                                data.computer_is(host.freshness == Freshness::Fresh, cx);
                            }
                        });
                    });
                }
                self.list = Some(list);
                self.problem = None;
            }
            Err(e) => {
                self.problem = Some(ListProblem::Failed(e));
                self.listing = None;
            }
        }
        cx.notify();
    }
}
impl Render for GroupChats {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if !self.client.advertises(FEATURE) {
            Notice::inline("group-chats-unavailable", Tone::Warning, "Update this computer to start a group chat.").into_any_element()
        } else if self.open_gone(cx) {
            Empty::new("group-chat-gone", "This Group Chat Was Deleted").then("Its members keep their own conversations and files.").fill().into_any_element()
        } else if let Some(chat) = &self.active {
            chat::kept(chat, cx)
        } else {
            self.create_page(cx)
        };
        div().track_focus(&self.focus).size_full().child(body)
    }
}

fn col() -> Div {
    div().flex().flex_col().min_w_0()
}
fn line() -> Div {
    div().flex().items_center().min_w_0().gap(S2)
}
/// How large the face or logo is that starts a row of the chat, whatever the row is: the room its
/// mark has too, and with a [`line`]'s gap where every row's words start ([`WORDS`]).
const FACE: Pixels = S6;
const WORDS: Pixels = S8;
/// What starts a row, in the room a face has.
fn lead(what: Option<AnyElement>) -> Div {
    div().w(FACE).flex_none().flex().items_center().justify_center().children(what)
}
fn label(words: impl Into<SharedString>) -> Div {
    div().text_ui(T::Small).medium().child(words.into())
}
fn prose(words: impl Into<SharedString>) -> Div {
    div().text_ui(T::Body).child(words.into())
}
fn note(words: impl Into<SharedString>, cx: &App) -> Div {
    div().text_ui(T::Caption).text_color(cx.theme().colors.text_muted).child(words.into())
}
fn icon(i: I, cx: &App) -> Icon {
    Icon::new(i).size(IconSize::Nav).color(cx.theme().colors.icon)
}
fn bot_look(p: &Person) -> Option<kuvo_box::areas::Look> {
    p.look.as_ref().map(|look| kuvo_box::areas::Look {
        color: kuvo_protocol::bot_look::meant(&look.color, look.paint.as_deref()).to_owned(),
        shape: look.shape.clone(),
        face: look.face.clone(),
        material: look.material.clone(),
    })
}
fn face(p: &Person, size: Pixels, cx: &App) -> AnyElement {
    match &p.member {
        Member::Bot(id) => bot_face(&id.bot, bot_look(p), size),
        Member::Session(s) => avatars::session_face(&s.session, p.provider.as_deref(), size, "session", cx),
    }
}
/// `what` of a member (their face, their name), which opens their own conversation where they have one.
fn opens(what: AnyElement, part: &str, key: &str, p: &Person, chat: &Entity<Chat>) -> AnyElement {
    let Some(session) = conversation_of(p).map(str::to_owned) else { return what };
    let (chat, selector) = (chat.clone(), format!("{part}-{key}"));
    let tip = format!("Open {}", p.name);
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex_none()
        .cursor_pointer()
        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(tip.clone()).build(cx))
        .on_click(move |_, _, cx| chat.update(cx, |_, cx| cx.emit(Event::Session(session.clone()))))
        .child(what)
        .into_any_element()
}
fn bot_face(bot: &str, look: Option<kuvo_box::areas::Look>, size: Pixels) -> AnyElement {
    look.map_or_else(|| AvatarFrame::blank(size).into_any_element(), |look| crate::areas::bot_face(bot, &look, size))
}
/// Whose working line it is: the one speaking, or nobody's.
fn worker(p: Option<&Person>) -> Worker {
    match p.map(|p| (p, bot_look(p))) {
        Some((_, Some(look))) => Worker::Bot { shape: Shape::of(&look.shape), material: Material::of(look.material.as_deref()), color: look.color.into() },
        Some((p, None)) => Worker::Agent(p.provider.clone().unwrap_or_default().into()),
        None => Worker::Agent("".into()),
    }
}
fn role(p: &Person) -> String {
    match (&p.member, &p.model) {
        (Member::Bot(_), _) => format!("Bot on {}", p.computer.name),
        (_, Some(model)) => format!("{model} session on {}", p.computer.name),
        _ => format!("Session on {}", p.computer.name),
    }
}
fn computer_notice(computer: &Computer) -> Option<String> {
    computer.notice.clone().or_else(|| match computer.freshness {
        Freshness::Fresh => None,
        Freshness::Unsupported => Some(format!("Update {} to join group chats.", computer.name)),
        Freshness::Checking => Some(format!("Checking {}…", computer.name)),
        _ => Some(format!("Reconnecting to {}…", computer.name)),
    })
}
fn leader(detail: &GroupChatDetail) -> Option<&Person> {
    bot(detail, &detail.summary.leader)
}
fn bot<'a>(detail: &'a GroupChatDetail, id: &str) -> Option<&'a Person> {
    detail.members.iter().map(|m| &m.person).find(|p| matches!(&p.member, Member::Bot(b) if b.bot == id))
}
fn person<'a>(d: &'a GroupChatDetail, id: &Member) -> Option<&'a Person> {
    d.members.iter().map(|m| &m.person).find(|p| &p.member == id)
}

#[cfg(all(test, feature = "stand-in"))]
mod tests;
