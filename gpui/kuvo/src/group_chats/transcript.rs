use super::*;
use crate::{
    composer::{
        dock::{self, Transcript},
        tiles::sent_row,
    },
    entries::{self, Next, WorkingRoom},
    pictures::Looks,
    queue::chat_references::{self, Items},
    quote_reply::OnBar,
};
use kuvo_box::messages::{Content, Message as Drawn, Step, Time, UserMessage};
use kuvo_ui::{
    chat_list::chat_list,
    menu::{Menu, MenuEntry, PopoverMenu},
    selection::{self, Lead, SelectableText, SelectionState, Unit, UnitId},
};
use std::{borrow::Cow, rc::Rc};

const STATUS: &str = "group-chat-status";
/// The way back to earlier messages, while there are some.
const EARLIER: &str = "group-chat-earlier";

#[derive(PartialEq)]
pub(super) struct Row {
    pub(super) key: String,
    pub(super) message: Option<Message>,
    /// What was written, as an ordinary conversation has it: your message, or an agent's words.
    /// None for a line about the chat.
    pub(super) drawn: Option<Drawn>,
}
impl Row {
    fn units(&self, items: Option<&Items>) -> Vec<Unit> {
        match (&self.drawn, &self.message) {
            (Some(drawn), _) => entries::message_units(drawn, &HashSet::new(), items),
            (None, Some(m)) => vec![Unit::new(&[0], m.text.clone(), Lead::Paragraph)],
            (None, None) => Vec::new(),
        }
    }
    /// A line about the chat, as it is.
    fn text(&self, words: &str, selection: &SelectionState) -> Div {
        div()
            .min_w_0()
            .child(SelectableText::new("group-chat-text", words.to_owned()).selectable(Some((selection.clone(), UnitId::new(self.key.clone(), &[0])))))
    }
}

/// What a member wrote, as an agent's words in a conversation.
fn said(key: &str, created: f64, words: String) -> Drawn {
    Drawn::Assistant(Step {
        id: key.to_owned(),
        time: Time { created, completed: None },
        agent: None,
        model: None,
        content: vec![Content::Text(words)],
        finish: None,
        error: None,
        metadata: None,
    }.into())
}

/// A file that came with a message, as its tile. One that isn't on this computer has no address.
fn tile(file: &SentFile) -> kuvo_box::attachments::Said {
    kuvo_box::attachments::Said {
        name: file.name.clone(),
        kind: serde_json::from_value(file.kind.clone().into()).unwrap_or_default(),
        kind_label: Some(file.kind_label.clone()),
        size: file.size.as_u64(),
        file: None,
        path: file.path.clone(),
        uri: Some(file.uri.clone()),
        written: None,
    }
}

fn yours(key: String, m: &Message) -> UserMessage {
    UserMessage {
        id: key,
        time: Time { created: m.at.as_f64().unwrap_or_default(), completed: None },
        text: m.text.clone(),
        files: Default::default(),
        metadata: None,
        read_parts: None,
        can_edit: false,
        attachments: m.files.as_ref().map(|files| files.iter().map(tile).collect()),
    }
}

impl Chat {
    /// Opens a message's file, as a conversation's opens. Where it can't, its tile says so.
    fn open_file(&mut self, path: &str, uri: Option<&str>, cx: &mut Context<Self>) {
        let (client, shown) = (self.client.clone(), kuvo_box::attachments::sent_file(path, uri));
        let task = cx.background_executor().spawn(async move { crate::open_shown::open_shown_file(&client, &shown) });
        let (previews, path) = (self.composer.read(cx).previews().clone(), std::path::PathBuf::from(path));
        cx.spawn(async move |chat, cx| {
            let trouble = task.await.err().map(|error| crate::conversation::sent_file_trouble(&error));
            previews.update(cx, |previews, cx| previews.set_trouble(path, trouble, cx));
            let _ = chat.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub(super) fn sync_rows(&mut self, cx: &App) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let mut rows: Vec<_> = data
            .messages
            .iter()
            .map(|m| {
                let key = format!("group-chat-message-{}", m.sequence);
                let created = m.at.as_f64().unwrap_or_default();
                let drawn = match m.kind {
                    MessageKind::User => Some(Drawn::User(yours(key.clone(), m).into())),
                    MessageKind::Speech | MessageKind::Question | MessageKind::Result => Some(said(&key, created, m.text.clone())),
                    _ => None,
                };
                Row {
                    key,
                    message: Some(m.clone()),
                    drawn,
                }
            })
            .collect();
        self.selection.set_rows(rows.iter().map(|r| r.key.as_str()));
        if data.has_earlier() {
            rows.insert(0, Row { key: EARLIER.into(), message: None, drawn: None });
        }
        // Keep one stable final row outside the selectable message history.
        let status = data.says_status(d);
        self.working_room.update(self.says_status(), status);
        let last = rows.iter().rposition(|row| row.message.is_some());
        self.working_room.stands(last.map(|_| Next::Line).into_iter().chain([Next::End]));
        if status {
            rows.push(Row { key: STATUS.into(), message: None, drawn: None });
        }
        // (As a conversation's: the reader stays on the first message under it as the page before comes.)
        let is_earlier = |rows: &[Row]| rows.first().is_some_and(|row| row.key == EARLIER);
        let start = usize::from(is_earlier(&self.rows) && (!is_earlier(&rows) || self.rows.get(1).map(|row| &row.key) != rows.get(1).map(|row| &row.key)));
        if start > 0 {
            self.list.list_state().splice(0..1, 0);
        }
        self.list.sync_rows(
            &self.rows[start..],
            &rows,
            |r| r.key.as_str(),
            |a, b| self.rows[start + a] != rows[b] || rows[b].message.is_none(),
        );
        self.rows = rows;
    }
    fn row(&self, i: usize, view: &Entity<Self>, cx: &App) -> AnyElement {
        let Some(row) = self.rows.get(i) else { return div().into_any_element() };
        let data = self.data.read(cx);
        if row.key == EARLIER {
            return entries::frame(i, &row.key, self.earlier(cx), false);
        }
        let Some(d) = &data.detail else { return div().into_any_element() };
        let starts = |what| {
            let selector = format!("starts-{}", row.key);
            lead(what).debug_selector(move || selector)
        };
        // (Each member's last row acts what happens to them; the others stand still.)
        let face_of = |p: &Person| match p.member {
            Member::Bot(_) if p.look.is_some() => {
                let stage = (self.moments.last(chat::member_id(p)) == Some(row.key.as_str())).then(|| self.stage.faces().clone());
                let key = if stage.is_some() { moments::key(chat::member_id(p)) } else { row.key.clone() };
                StagedFace::new(key, worker(Some(p)), FACE, stage).under(self.list.bottom_inset()).plays_along().into_any_element()
            }
            _ => face(p, FACE, cx),
        };
        let words_of = |words: Div| {
            let selector = format!("words-{}", row.key);
            words.min_w_0().debug_selector(move || selector)
        };
        let body = if row.key == STATUS {
            self.status(d, view, cx)
        } else if let Some(m) = &row.message {
            let author = m.author.as_ref().and_then(|id| person(d, id));
            let opens_file = |view: &Entity<Self>| {
                let view = view.clone();
                move |path: &str, uri: Option<&str>, cx: &mut App| view.update(cx, |chat, cx| chat.open_file(path, uri, cx))
            };
            let mut looks = Looks::none();
            looks.previews = Some(self.composer.read(cx).previews().read(cx));
            looks.items = self.items.items();
            let open = opens_file(view);
            looks.file_actions.open_path = Rc::new(move |path, uri, _, cx| open(path, uri, cx));
            // (A picture is named by its message and its path.)
            let open = opens_file(view);
            looks.open = Rc::new(move |id, _, cx| {
                if let Some((_, path)) = id.split_once('@') {
                    open(path, None, cx);
                }
            });
            let drawn = row.drawn.as_ref().map(|drawn| entries::message_body(i, &row.key, drawn, &HashSet::new(), |_, _| {}, &self.selection, &looks, cx));
            let files = m.files.as_ref().filter(|_| m.kind != MessageKind::User).and_then(|_| {
                sent_row(i, &kuvo_box::attachments::of_message(&yours(row.key.clone(), m)).carried, &looks, cx)
            });
            if let Some(drawn) = drawn {
                if m.kind == MessageKind::User {
                    // (What it answers, over it: that may be far above.)
                    match &m.answers {
                        Some(asked) => col()
                            .gap(S1)
                            .child(line().justify_end().child(note(asked.clone(), cx).debug_selector(|| "group-chat-answers".into())))
                            .child(drawn)
                            .into_any_element(),
                        None => drawn,
                    }
                } else {
                    col()
                        .gap(S1)
                        .child(
                            line()
                                .flex_wrap()
                                .child(starts(author.map(|p| opens(face_of(p), "face", &row.key, p, view))))
                                .children(author.map(|p| opens(label(p.name.clone()).into_any_element(), "name", &row.key, p, view))),
                        )
                        .child(div().pl(WORDS).child(words_of(div()).child(drawn)))
                        .children(files.map(|files| line().pl(WORDS).child(files)))
                        .into_any_element()
                }
            } else {
                let mark = match m.kind {
                    MessageKind::Pass => Some(I::ArrowRight),
                    MessageKind::Request => Some(I::Hand),
                    _ => None,
                };
                let mark = mark.map(|mark| icon(mark, cx).into_any_element());
                line()
                    .child(starts(mark.or_else(|| author.filter(|_| m.kind == MessageKind::Added).map(|p| opens(face_of(p), "face", &row.key, p, view)))))
                    .child(words_of(row.text(&m.text, &self.selection)).text_ui(T::Caption).text_color(cx.theme().colors.text_muted))
                    .child(note(m.time_words.clone(), cx))
                    .into_any_element()
            }
        } else {
            return div().into_any_element();
        };
        let selector = row.key.clone();
        let body = div().debug_selector(move || selector).child(body).into_any_element();
        let Some(m) = row.message.as_ref().filter(|_| row.drawn.is_some()) else {
            // (What's under its last row is the list's.)
            return entries::framed(i, &row.key, body, if row.key == STATUS { px(0.) } else { S5 }, None);
        };
        let yours = m.kind == MessageKind::User;
        let has_words = !m.text.trim().is_empty();
        let text = m.text.clone();
        let key = row.key.clone();
        let chat = view.clone();
        let list = self.list.clone();
        let actions = entries::Actions {
            time: m.time_words.clone(),
            shown: !yours && self.rows.get(i + 1).is_none_or(|next| next.key == STATUS),
            copied: false,
            copy: has_words.then(|| Rc::new(move |_: &mut Window, cx: &mut App| selection::copy_to_clipboard(text.clone(), cx)) as _),
            quote: (has_words && self.quotes(cx)).then(|| Rc::new(move |window: &mut Window, cx: &mut App| {
                let chat = chat.read(cx);
                let Some(row) = chat.rows.iter().find(|row| row.key == key) else { return };
                let items = chat.items.items();
                let words = row.units(items.as_deref()).into_iter().map(|unit| unit.text.to_string()).collect::<Vec<_>>().join("\n\n");
                let composer = chat.composer.clone();
                composer.update(cx, |composer, cx| composer.quote(&kuvo_ui::markdown::plain_items(&words), cx));
                window.focus(&composer.read(cx).focus_handle(cx), cx);
            }) as _),
            edit: None,
        };
        let reach = Rc::new(move |bounds, _: &mut App| list.show(bounds));
        // (What it's doing starts where the answer will.)
        let near = self.rows.get(i + 1).is_some_and(|next| next.key == STATUS || yours && next.message.as_ref().is_some_and(|m| m.kind != MessageKind::User));
        let footer = entries::actions_row(&row.key, yours, near, if yours { px(0.) } else { WORDS }, actions, Some(reach), cx);
        entries::framed(i, &row.key, body, S5, Some(footer))
    }

    /// The top row, while there are earlier messages: they're read as it comes into view.
    fn earlier(&self, cx: &App) -> AnyElement {
        let data = self.data.clone();
        if let Some(why) = &data.read(cx).earlier_failed {
            return kuvo_ui::CouldntLoad::new("earlier-failed", "Earlier messages couldn’t be read.")
                .then(why.clone())
                .on_retry(move |_, _, cx| data.update(cx, |data, cx| data.try_earlier_again(cx)))
                .into_any_element();
        }
        kuvo_ui::LoadingLabel::new("earlier", "Loading earlier messages…").compact().into_any_element()
    }

    /// What the chat does, with the way on without whoever it waits for. While their turn shows what
    /// it does, that comes under the pointer.
    fn status(&self, d: &GroupChatDetail, view: &Entity<Self>, cx: &App) -> AnyElement {
        const GROUP: &str = "group-chat-status-row";
        let data = self.data.read(cx);
        let way = self.way_on(d, view).filter(|_| data.fresh());
        let quiet = data.waits(d).is_none() && d.summary.attention.is_none();
        let said = data.status(d, &self.stage, self.list.bottom_inset(), cx);
        // Where a member stopped at a sign-in, its words lead to that member's chat, which asks for it.
        let said = match d.summary.open.as_ref().filter(|_| data.fresh() && d.summary.attention.is_some()) {
            Some(open) => {
                let (chat, session) = (view.clone(), open.session.clone());
                div().id("group-chat-status-opens").debug_selector(|| "group-chat-status-opens".into()).cursor_pointer().on_click(move |_, _, cx| chat.update(cx, |_, cx| cx.emit(Event::Session(session.clone())))).child(said).into_any_element()
            }
            None => said,
        };
        // (In a narrow window the way on goes under the words, in line with them.)
        line()
            .group(GROUP)
            .w_full()
            .when(!quiet, |v| v.flex_wrap())
            .child(div().when(quiet, |v| v.flex_1()).when(!quiet, |v| v.flex_auto()).min_w_0().child(said))
            .children(way.map(|way| div().flex_none().when(!quiet, |v| v.pl(WORDS)).when(quiet, |v| v.invisible().group_hover(GROUP, |v| v.visible())).child(way)))
            .into_any_element()
    }

    /// Go on without a member, or with another leader where that's who is missing.
    fn way_on(&self, d: &GroupChatDetail, view: &Entity<Self>) -> Option<AnyElement> {
        let waiting = d.waiting.as_ref();
        let small = |id: &'static str, words: String| Button::new(id, words).outlined().size(ButtonSize::Small).disabled(self.moving.is_some());
        if waiting.is_some_and(|w| w.go_on) {
            let chat = view.clone();
            return Some(small("group-chat-go-on", "Go On Without It".into()).on_click(move |_, _, cx| chat.update(cx, |v, cx| v.go_on(cx))).into_any_element());
        }
        let leaders = waiting.map(|w| &w.leaders).or_else(|| d.rest.as_ref()?.leaders.as_ref())?;
        let bots: Vec<&Person> = d.members.iter().map(|m| &m.person).filter(|p| matches!(&p.member, Member::Bot(b) if b.bot != d.summary.leader)).collect();
        let could: Vec<&Person> = bots.iter().copied().filter(|p| leaders.contains(&p.member)).collect();
        let first = could.first()?;
        if bots.len() == 1 {
            let (chat, bot) = (view.clone(), chat::member_id(first).to_owned());
            let button = small("group-chat-lead", format!("Let {} Lead", first.name));
            return Some(button.on_click(move |_, _, cx| chat.update(cx, |v, cx| v.lead(bot.clone(), cx))).into_any_element());
        }
        let rows: Vec<(Person, bool)> = bots.iter().map(|p| ((*p).clone(), could.contains(p))).collect();
        let chat = view.clone();
        let menu = move |_: &mut Window, cx: &mut App| {
            cx.new(|cx| {
                rows.iter().fold(Menu::new(cx).header("Who leads from here?"), |menu, (person, could)| {
                    let (drawn, chat, bot) = (person.clone(), chat.clone(), chat::member_id(person).to_owned());
                    let away = computer_notice(&person.computer).filter(|_| !could);
                    menu.entry(
                        MenuEntry::new(person.name.clone())
                            .leading(move || bot_face(chat::member_id(&drawn), bot_look(&drawn), S6))
                            .description(away.unwrap_or_else(|| role(person)))
                            .disabled(!could)
                            .on_select(move |_, cx| chat.update(cx, |v, cx| v.lead(bot.clone(), cx))),
                    )
                })
            })
        };
        Some(PopoverMenu::button("group-chat-leaders", small("group-chat-choose-leader", "Choose a New Leader".into()), menu).above().align_right().into_any_element())
    }

    /// Whether its last row says what the chat does.
    pub(super) fn says_status(&self) -> bool {
        self.rows.last().is_some_and(|r| r.key == STATUS)
    }

    pub(super) fn transcript(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let list = chat_list(&self.list, move |i, _, cx| {
            if view.read(cx).rows.get(i).is_some_and(|row| row.key == EARLIER) {
                let data = view.read(cx).data.clone();
                cx.defer(move |cx| data.update(cx, |data, cx| data.read_earlier(cx)));
            }
            view.read(cx).row(i, &view, cx)
        }).track_text(&self.selection);
        let list = if self.says_status() { list.bottom_space(WorkingRoom::UNDER) } else { list.bottom_space(WorkingRoom::BUTTONS + self.working_room.left(window, cx)) };
        let scroll = self.list.clone();
        dock::transcript(
            "group-chat-transcript",
            &self.selection,
            &self.transcript,
            list,
            move |by| scroll.scroll_by(by),
            cx,
        )
    }
    /// Asks which items its messages name, newest first, as its leader's own conversation has them.
    pub(super) fn read_items(&mut self, d: &GroupChatDetail, cx: &mut Context<Self>) {
        let Some(owner) = leader(d).and_then(|person| person.conversation.as_deref()) else { return };
        let texts = self.rows.iter().rev().filter_map(|row| row.drawn.as_ref()).flat_map(chat_references::message_text).map(Cow::Borrowed);
        self.items.refresh(texts, owner, &self.client, self.live, self.list.clone(), cx);
    }
    fn selected_text(&self) -> String {
        let items = self.items.items();
        self.selection.text(&self.rows, |r| &r.key, |r| r.units(items.as_deref()), false)
    }
    fn clipboard_text(&self) -> String {
        let items = self.items.items();
        self.selection.clipboard_text(&self.rows, |r| &r.key, |r| r.units(items.as_deref()))
    }
    /// Whether it's read yet, so there's a composer to answer a quote in.
    fn quotes(&self, cx: &App) -> bool {
        self.data.read(cx).detail.is_some()
    }
    pub(super) fn quote_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_text();
        self.quoting.open(&self.selection, &self.composer, &text, window, cx);
        cx.notify();
    }
    pub(super) fn selection_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let quote: Option<OnBar<Self>> = self.quotes(cx).then(|| Rc::new(Self::quote_selection) as OnBar<Self>);
        let markdown: OnBar<Self> = Rc::new(|this, _, cx| {
            let items = this.items.items();
            selection::copy_to_clipboard(this.selection.text(&this.rows, |r| &r.key, |r| r.units(items.as_deref()), true), cx);
            this.selection.put_card_away();
            cx.notify();
        });
        self.quoting.bar(&self.selection, &self.composer, None, quote, Some(markdown), cx)
    }
}
impl Transcript for Chat {
    fn selection(&self) -> &SelectionState {
        &self.selection
    }
    fn copy(&mut self, _: &selection::Copy, _: &mut Window, cx: &mut Context<Self>) {
        selection::copy_to_clipboard(self.clipboard_text(), cx);
    }
    fn select_all(&mut self, _: &selection::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if let (Some(a), Some(b)) = (self.rows.iter().find(|r| r.key != EARLIER), self.rows.iter().rfind(|r| r.key != STATUS)) {
            self.selection.select_all(&a.key, &b.key);
            cx.notify();
        }
    }
    fn menu(view: &Entity<Self>, window: &mut Window, cx: &mut App) -> Entity<Menu> {
        let chat = view.read(cx);
        let link = chat.selection.link_at(window.mouse_position());
        let (text, quotes) = (chat.clipboard_text(), chat.quotes(cx));
        let (all, quote) = (view.clone(), view.clone());
        cx.new(|cx| {
            let mut menu = Menu::new(cx);
            if let Some(link) = link {
                menu = menu
                    .entry(MenuEntry::new("Copy Link").on_select(move |_, cx| selection::copy_to_clipboard(link.clone(), cx)))
                    .separator();
            }
            let none = text.is_empty();
            menu = menu.entry(
                MenuEntry::new("Copy")
                    .shortcut(selection::COPY_KEYS)
                    .disabled(none)
                    .on_select(move |_, cx| selection::copy_to_clipboard(text.clone(), cx)),
            );
            if quotes {
                menu = menu.entry(
                    MenuEntry::new("Quote")
                        .disabled(none)
                        .on_select(move |w, cx| quote.update(cx, |v, cx| v.quote_selection(w, cx))),
                );
            }
            menu.entry(
                MenuEntry::new("Select All")
                    .shortcut(selection::SELECT_ALL_KEYS)
                    .on_select(move |w, cx| all.update(cx, |v, cx| v.select_all(&selection::SelectAll, w, cx))),
            )
        })
    }
}
