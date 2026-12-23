use super::*;
use crate::{
    composer::dock::{self, Transcript},
    entries,
    pictures::Looks,
    quote_reply::OnBar,
};
use kuvo_box::messages::{Content, Message as Drawn, Step, Time, UserMessage};
use kuvo_ui::{
    chat_list::chat_list,
    markdown,
    menu::{Menu, MenuEntry},
    selection::{self, Lead, SelectableText, SelectionState, Unit, UnitId},
};
use std::{ops::Range, rc::Rc};

const STATUS: &str = "group-chat-status";

#[derive(PartialEq)]
pub(super) struct Row {
    key: String,
    message: Option<Message>,
    /// What was written, as an ordinary conversation has it: your message, or an agent's words
    /// (the result's are one step). None for a line about the chat.
    drawn: Option<Drawn>,
    /// The result's parts after its summary: each one's title, and which of its words are its.
    facts: Vec<(&'static str, Range<usize>)>,
    /// The result this row shows.
    result: Option<String>,
}
impl Row {
    fn units(&self) -> Vec<Unit> {
        match (&self.drawn, &self.message) {
            (Some(drawn), _) => entries::message_units(drawn, &HashSet::new(), None),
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
fn said(key: &str, created: f64, words: Vec<String>) -> Drawn {
    Drawn::Assistant(Step {
        id: key.to_owned(),
        time: Time { created, completed: None },
        agent: None,
        model: None,
        content: words.into_iter().map(Content::Text).collect(),
        finish: None,
        error: None,
        metadata: None,
    })
}

fn result_of<'a>(d: &'a GroupChatDetail, m: &Message) -> Option<&'a GroupChatResult> {
    let id = m.result_id.as_ref()?;
    d.results.iter().find(|r| &r.id == id)
}

/// The result's words, its summary first, and the parts they make. Each thing written is words of
/// its own, so what one leaves open (a fence, a list) ends with it.
fn result_words(d: &GroupChatDetail, result: &GroupChatResult) -> (Vec<String>, Vec<(&'static str, Range<usize>)>) {
    let mut words = vec![result.summary.clone()];
    let mut facts = Vec::new();
    let mut add = |title, part: Vec<String>| {
        let start = words.len();
        words.extend(part);
        facts.push((title, start..words.len()));
    };
    for item in &result.decided {
        let title = if item.recommendation { "Recommended" } else { "Decided" };
        add(title, vec![item.text.clone(), item.why.clone()]);
    }
    for item in &result.open {
        add("Still open", std::iter::once(&item.question).chain(&item.positions).chain(&item.missing).cloned().collect());
    }
    for task in &result.tasks {
        let name = person(d, &task.member).map_or("Member", |p| p.name.as_str());
        let after = task.depends_on.iter().filter_map(|id| result.tasks.iter().find(|t| &t.id == id));
        let mut part = vec![format!("{} · {}", markdown::escaped(name), task.task), markdown::escaped(&task.words)];
        part.extend(after.map(|first| format!("After {}", first.task)));
        add("Who does what", part);
    }
    (words, facts)
}

impl Chat {
    pub(super) fn sync_rows(&mut self, cx: &App) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let mut rows: Vec<_> = data
            .messages
            .iter()
            .map(|m| {
                if let Some(result) = result_of(d, m) {
                    let key = format!("group-chat-result-{}", result.id);
                    let (words, facts) = result_words(d, result);
                    let drawn = Some(said(&key, m.at.as_f64().unwrap_or_default(), words));
                    return Row { key, message: Some(m.clone()), drawn, facts, result: Some(result.id.clone()) };
                }
                let key = format!("group-chat-message-{}", m.sequence);
                let created = m.at.as_f64().unwrap_or_default();
                let drawn = match m.kind {
                    MessageKind::User => Some(Drawn::User(UserMessage {
                        id: key.clone(),
                        time: Time { created, completed: None },
                        text: m.text.clone(),
                        files: vec![],
                        metadata: None,
                        read_parts: None,
                        can_edit: false,
                        attachments: m.sequence.as_u64().and_then(|n| self.files.get(&n).cloned()),
                    })),
                    MessageKind::Speech | MessageKind::Question => Some(said(&key, created, vec![m.text.clone()])),
                    _ => None,
                };
                Row {
                    key,
                    message: Some(m.clone()),
                    drawn,
                    facts: vec![],
                    result: None,
                }
            })
            .collect();
        self.selection.set_rows(rows.iter().map(|r| r.key.as_str()));
        // Keep one stable final row outside the selectable message history.
        let ended = d.summary.state == GroupChatState::Resting && rows.last().is_some_and(|r| r.result.is_some());
        if !ended {
            rows.push(Row { key: STATUS.into(), message: None, drawn: None, facts: vec![], result: None });
        }
        self.list.sync_rows(
            &self.rows,
            &rows,
            |r| r.key.as_str(),
            |a, b| self.rows[a] != rows[b] || rows[b].message.is_none() || rows[b].result.is_some(),
        );
        self.rows = rows;
    }
    fn row(&self, i: usize, view: &Entity<Self>, compact: bool, cx: &App) -> AnyElement {
        let Some(row) = self.rows.get(i) else { return div().into_any_element() };
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return div().into_any_element() };
        let body = if row.key == STATUS {
            data.status(d, cx)
        } else if let Some(m) = row.message.as_ref().filter(|_| row.result.is_none()) {
            let author = m.author.as_ref().and_then(|id| person(d, id));
            let drawn = row
                .drawn
                .as_ref()
                .map(|drawn| entries::message_body(i, &row.key, drawn, &HashSet::new(), |_, _| {}, &self.selection, &Looks::none(), cx));
            if let Some(drawn) = drawn {
                if m.kind == MessageKind::User {
                    drawn
                } else {
                    col()
                        .gap(S1)
                        .child(
                            line()
                                .flex_wrap()
                                .when_some(author, |v, p| v.child(face(p, S6, cx)).child(label(p.name.clone())))
                                .child(note(m.time_words.clone(), cx)),
                        )
                        .child(div().min_w_0().pl(S8).child(drawn))
                        .into_any_element()
                }
            } else {
                let mark = match m.kind {
                    MessageKind::Pass => Some(I::ArrowRight),
                    MessageKind::Request => Some(I::Hand),
                    _ => None,
                };
                line()
                    .pl(S8)
                    .when_some(mark, |r, i| r.child(icon(i, cx)))
                    .when_some(author.filter(|_| m.kind == MessageKind::Added), |r, p| r.child(face(p, S5, cx)))
                    .child(
                        row.text(&m.text, &self.selection)
                            .text_ui(T::Caption)
                            .text_color(cx.theme().colors.text_muted),
                    )
                    .child(note(m.time_words.clone(), cx))
                    .into_any_element()
            }
        } else if let (Some(m), Some(Drawn::Assistant(step))) = (&row.message, &row.drawn)
            && let Some(result) = result_of(d, m)
        {
            let latest = d.result.as_ref().is_some_and(|r| r.id == result.id);
            let ended = latest && d.summary.state == GroupChatState::Resting;
            let words = |n| entries::step_words(&row.key, step, n, &self.selection, &Looks::none());
            let head = line()
                .flex_wrap()
                .when_some(leader(d).filter(|_| !result.fallback), |r, p| {
                    r.child(face(p, S6, cx)).child(label(p.name.clone()))
                })
                .child(note("Group chat result", cx))
                .when(ended, |r| r.child(note(d.status.clone(), cx)))
                .child(note(m.time_words.clone(), cx));
            let details = col().gap(S3).children(row.facts.iter().map(|(title, part)| {
                let label = label(*title).text_color(cx.theme().colors.text_muted);
                let body = col().gap(S1).children(part.clone().filter_map(&words));
                if compact {
                    col().gap(S1).child(label).child(body)
                } else {
                    line()
                        .items_start()
                        .child(label.w(kuvo_ui::theme::scaled(px(122.))).flex_none())
                        .child(body.flex_1())
                }
            }));
            let mut footer = line().flex_wrap();
            if let Some(n) = &result.note {
                let (id, chat) = (n.item.clone(), view.clone());
                footer = footer.child(
                    Button::new("group-chat-item", n.words.clone())
                        .ghost()
                        .icon(I::Queue)
                        .size(ButtonSize::Small)
                        .on_click(move |_, _, cx| chat.update(cx, |_, cx| cx.emit(Event::Item(id.clone())))),
                );
            }
            footer = footer.child(div().flex_1());
            if latest && data.fresh() && d.actions.start_work {
                let chat = view.clone();
                footer = footer.child(
                    div().debug_selector(|| "group-chat-hand-out".into()).child(
                        Button::new("group-chat-hand-out", "Hand Out the Work")
                            .size(ButtonSize::Small)
                            .primary()
                            .disabled(self.starting.is_some())
                            .on_click(move |_, _, cx| chat.update(cx, |v, cx| v.start(cx))),
                    ),
                );
            }
            if let (Some(session), Some(p)) = (&result.answer_conversation, leader(d)) {
                let (session, bot, chat) = (session.clone(), d.summary.leader.clone(), view.clone());
                footer = footer.child(
                    Button::new("group-chat-answer", format!("Answer {}", p.name))
                        .primary()
                        .size(ButtonSize::Small)
                        .on_click(move |_, _, cx| chat.update(cx, |_, cx| cx.emit(Event::Answer(bot.clone(), session.clone())))),
                );
            }
            col()
                .gap(S2)
                .child(head)
                .child(div().min_w_0().pl(S8).children(words(0)))
                .child(Card::new().selector("group-chat-result").child(details).child(footer))
                .when(ended && !data.fresh(), |v| v.child(data.status(d, cx)))
                .into_any_element()
        } else {
            return div().into_any_element();
        };
        let selector = row.key.clone();
        entries::frame(i, &row.key, div().debug_selector(move || selector).child(body).into_any_element(), row.key == STATUS)
    }

    pub(super) fn transcript(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let list = chat_list(&self.list, move |i, _, cx| view.read(cx).row(i, &view, compact, cx));
        let list = if self.rows.last().is_some_and(|row| row.key == STATUS) { list } else { list.bottom_space(S3) };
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
    fn selected_text(&self) -> String {
        self.selection.text(&self.rows, |r| &r.key, Row::units, false)
    }
    fn clipboard_text(&self) -> String {
        self.selection.clipboard_text(&self.rows, |r| &r.key, Row::units)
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
            selection::copy_to_clipboard(this.selection.text(&this.rows, |r| &r.key, Row::units, true), cx);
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
        if let (Some(a), Some(b)) = (self.rows.first(), self.rows.iter().rfind(|r| r.key != STATUS)) {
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
