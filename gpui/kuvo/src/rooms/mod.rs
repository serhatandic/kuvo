//! Rooms in Bots. Only selection, drafts and display state live here. The
//! opening computer supplies the roster, floor, result and every action.
use crate::areas::Reading;
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Pixels, SharedString, Subscription, Task, Window, div, prelude::*,
    px,
};
use kuvo_box::{BoxClient, rooms::*};
use kuvo_ui::{
    ActiveTheme, AvatarFrame, Button, ButtonSize, Card, CouldntLoad, Empty, Icon, IconName as I, IconSize, ListHeader, LoadingLabel, Notice,
    OptionCard, OptionMark, SearchField, StyledType, TextField, TextFieldEvent, Tone, TypeSize as T, option_list, theme::space::*,
};
use std::collections::{HashMap, HashSet};

mod chat;
mod create;
mod link;
mod projection;
mod transcript;
use chat::Chat;
pub(crate) use link::RoomLink;

pub(crate) const NEW: &str = "new-room";
pub(crate) fn key(room: &Reference) -> String {
    format!("room:{}:{}", room.id, room.host)
}
fn reference(key: &str) -> Option<Reference> {
    let (id, host) = key.strip_prefix("room:")?.split_once(':')?;
    Some(Reference {
        id: id.into(),
        host: host.into(),
    })
}
pub(crate) fn is_room(key: &str) -> bool {
    key == NEW || reference(key).is_some()
}

pub(crate) enum Event {
    Pick(String),
    Back,
    Answer(String, String),
    Item(String),
}

pub(crate) struct Rooms {
    client: BoxClient,
    live: bool,
    on_screen: bool,
    selected: Option<String>,
    focus: FocusHandle,
    pub list: Option<RoomList>,
    pub wake: u64,
    pub problem: Option<String>,
    listing: Option<Task<()>>,
    pub expanded: HashSet<String>,
    form: create::Form,
    chats: HashMap<String, Entity<Chat>>,
    active: Option<Entity<Chat>>,
    links: Vec<Subscription>,
}

impl EventEmitter<Event> for Rooms {}
impl Focusable for Rooms {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.active.as_ref().map(|v| v.focus_handle(cx)).unwrap_or_else(|| self.focus.clone())
    }
}
impl Rooms {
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
            expanded: HashSet::new(),
            form: Default::default(),
            chats: HashMap::new(),
            active: None,
            links: vec![],
        }
    }
    pub fn title(&self, cx: &App) -> Option<String> {
        self.active.as_ref()?.read(cx).title(cx)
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
        let selected = selected.filter(|s| is_room(s));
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
        if let Some((key, room)) = selected.and_then(|key| Some((key, reference(key)?))) {
            let chat = self
                .chats
                .entry(key.into())
                .or_insert_with(|| cx.new(|cx| Chat::new(self.client.clone(), room, self.live, cx)))
                .clone();
            self.links.push(cx.subscribe(&chat, |_, _, event: &Event, cx| match event {
                Event::Answer(bot, session) => cx.emit(Event::Answer(bot.clone(), session.clone())),
                Event::Item(id) => cx.emit(Event::Item(id.clone())),
                _ => {}
            }));
            self.links.push(cx.observe(&chat, |_, _, cx| cx.notify()));
            chat.update(cx, |v, cx| v.show(self.on_screen || !self.live, cx));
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
            if self.list.is_some() {
                self.problem = Some("Reconnecting…".into());
            }
            if let Some(chat) = &self.active {
                chat.update(cx, |v, cx| v.show(false, cx));
            }
            return;
        }
        if selected == Some(NEW) && self.selected.as_deref() == selected && self.form.needs_refresh() {
            self.candidates(cx);
        }
        if self.selected.as_deref() != selected.filter(|k| is_room(k)) || (selected.and_then(reference).is_some() && self.active.is_none()) {
            self.selected = None;
            self.show(selected, cx);
        }
        if let Some(chat) = &self.active {
            chat.update(cx, |v, cx| v.show(self.on_screen || !self.live, cx));
        }
        if !self.live {
            self.listed(self.client.rooms(), cx);
            return;
        }
        if self.listing.is_some() {
            return;
        }
        let client = self.client.clone();
        self.listing = Some(cx.spawn(async move |this, cx| {
            loop {
                let feed = client.follow_rooms();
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
                            this.update(cx, |v, cx| {
                                v.problem = Some("Refreshing rooms…".into());
                                cx.notify();
                            })
                            .ok();
                            break;
                        }
                    }
                }
            }
        }));
    }
    fn listed(&mut self, answer: kuvo_box::Result<RoomList>, cx: &mut Context<Self>) {
        match answer {
            Ok(list) => {
                self.list = Some(list);
                self.problem = None;
            }
            Err(e) => {
                self.problem = Some(e.to_string());
                self.listing = None;
            }
        }
        cx.notify();
    }
}
impl Render for Rooms {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if !self.client.advertises(FEATURE) {
            Notice::inline("rooms-unavailable", Tone::Warning, "Rooms aren’t available on this computer.").into_any_element()
        } else if let Some(chat) = &self.active {
            chat.clone().into_any_element()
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
fn face(p: &Person, size: Pixels, cx: &App) -> AnyElement {
    match (&p.member, &p.look) {
        (Member::Bot(id), Some(look)) => crate::areas::bot_face(
            &id.bot,
            &kuvo_box::areas::Look {
                color: look.color.clone(),
                shape: look.shape.clone(),
                face: look.face.clone(),
            },
            size,
        ),
        (Member::Bot(_), _) => AvatarFrame::blank(size).into_any_element(),
        _ => AvatarFrame::new(size).disc().child(icon(I::Message, cx)).into_any_element(),
    }
}
fn role(p: &Person) -> String {
    match (&p.member, &p.model) {
        (Member::Bot(_), _) => format!("Bot on {}", p.computer.name),
        (_, Some(model)) => format!("{model} session on {}", p.computer.name),
        _ => format!("Session on {}", p.computer.name),
    }
}
pub(crate) fn computer_notice(computer: &Computer) -> Option<String> {
    computer.notice.clone().or_else(|| match computer.freshness {
        Freshness::Fresh => None,
        Freshness::Unsupported => Some(format!("Update {} to join rooms.", computer.name)),
        Freshness::Checking => Some(format!("Checking {}…", computer.name)),
        _ => Some(format!("Reconnecting to {}…", computer.name)),
    })
}
fn leader(detail: &RoomDetail) -> Option<&Person> {
    detail
        .members
        .iter()
        .map(|m| &m.person)
        .find(|p| matches!(&p.member, Member::Bot(b) if b.bot==detail.summary.leader))
}
fn person<'a>(d: &'a RoomDetail, id: &Member) -> Option<&'a Person> {
    d.members.iter().map(|m| &m.person).find(|p| &p.member == id)
}

#[cfg(all(test, feature = "stand-in"))]
mod tests;
