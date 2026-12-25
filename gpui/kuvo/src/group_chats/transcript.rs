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
    menu::{Menu, MenuEntry, PopoverMenu},
    selection::{self, Lead, SelectableText, SelectionState, Unit, UnitId},
};
use std::rc::Rc;

const STATUS: &str = "group-chat-status";

/// One line or passage of a result's part: which of the result's words it is, and what's beside it.
#[derive(PartialEq)]
struct Piece {
    words: usize,
    /// It says more about the one above it.
    quiet: bool,
    /// It's close to the one above it.
    close: bool,
    /// Whose work it is: their face is by the first line of it.
    who: Option<Member>,
    end: End,
}
#[derive(PartialEq)]
enum End {
    Nothing,
    /// It's asked over the message box, and nobody has answered.
    WaitsForYou,
    Says(String),
    /// When it was said, right after its words.
    Said(String),
}

#[derive(PartialEq)]
pub(super) struct Row {
    key: String,
    message: Option<Message>,
    /// What was written, as an ordinary conversation has it: your message, or an agent's words
    /// (the result's are one step). None for a line about the chat.
    pub(super) drawn: Option<Drawn>,
    /// The result's parts after its summary, each under its title.
    facts: Vec<(&'static str, Vec<Piece>)>,
    /// The result this row shows.
    result: Option<String>,
}
impl Row {
    pub(super) fn key(&self) -> &str {
        &self.key
    }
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

/// A file you sent, as its tile. One that isn't on this computer has no address.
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

fn result_of<'a>(d: &'a GroupChatDetail, m: &Message) -> Option<&'a GroupChatResult> {
    let id = m.result_id.as_ref()?;
    d.results.iter().find(|r| &r.id == id)
}

/// The result's words, its summary first, and the parts they make. Each thing written is words of
/// its own, so what one leaves open (a fence, a list) ends with it.
fn result_words(d: &GroupChatDetail, result: &GroupChatResult) -> (Vec<String>, Vec<(&'static str, Vec<Piece>)>) {
    let mut words = vec![result.summary.clone()];
    let mut add = |text: String, quiet| {
        words.push(text);
        Piece { words: words.len() - 1, quiet, close: quiet, who: None, end: End::Nothing }
    };
    let (mut decided, mut recommended, mut open, mut answered, mut work) = (vec![], vec![], vec![], vec![], vec![]);
    for item in &result.decided {
        let part = if item.recommendation { &mut recommended } else { &mut decided };
        part.extend([add(item.text.clone(), false), add(item.why.clone(), true)]);
    }
    for item in &result.open {
        let mut asked = add(item.question.clone(), false);
        if let Some(answer) = &item.answer {
            let said = add(format!("**{}:** {}", markdown::escaped(&answer.by), answer.text), false);
            answered.extend([asked, Piece { close: true, end: End::Said(answer.time_words.clone()), ..said }]);
            continue;
        }
        if item.for_you == Some(true) {
            asked.end = End::WaitsForYou;
        }
        open.push(asked);
        open.extend(item.positions.iter().chain(&item.missing).map(|said| add(said.clone(), true)));
    }
    for task in &result.tasks {
        let name = person(d, &task.member).map_or("Member", |p| p.name.as_str());
        let part = add(format!("{} · {}", markdown::escaped(name), task.task), false);
        let end = if task.words.is_empty() { End::Nothing } else { End::Says(task.words.clone()) };
        work.push(Piece { close: true, who: Some(task.member.clone()), end, ..part });
        let after = task.depends_on.iter().filter_map(|id| result.tasks.iter().find(|t| &t.id == id));
        work.extend(after.map(|first| Piece { who: Some(task.member.clone()), ..add(format!("After {}", first.task), true) }));
    }
    let parts = [("Decided", decided), ("Recommended", recommended), ("Still open", open), ("Answered", answered), ("Who does what", work)];
    (words, parts.into_iter().filter(|(_, pieces)| !pieces.is_empty()).collect())
}

impl Chat {
    /// Who posted `row`, and as what; none for a line about the chat, one of yours, or where the
    /// member has no conversation to read.
    pub(super) fn poster(&self, row: &Row, d: &GroupChatDetail) -> Option<(Person, Post)> {
        let message = row.message.as_ref()?;
        let (who, post) = match result_of(d, message) {
            Some(result) if result.fallback => return None,
            Some(result) => (bot(d, &result.leader)?, Post::Result(result.id.clone())),
            None if matches!(message.kind, MessageKind::Speech | MessageKind::Question) => (person(d, message.author.as_ref()?)?, Post::Message(message.sequence.as_u64()?)),
            None => return None,
        };
        conversation_of(who)?;
        Some((who.clone(), post))
    }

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
                        attachments: m.files.as_ref().map(|files| files.iter().map(tile).collect()),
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
        if data.says_status(d) {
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
        let starts = |what| {
            let selector = format!("starts-{}", row.key);
            lead(what).debug_selector(move || selector)
        };
        let words_of = |words: Div| {
            let selector = format!("words-{}", row.key);
            words.min_w_0().debug_selector(move || selector)
        };
        let body = if row.key == STATUS {
            self.status(d, view, cx)
        } else if let Some(m) = row.message.as_ref().filter(|_| row.result.is_none()) {
            let author = m.author.as_ref().and_then(|id| person(d, id));
            let drawn = row
                .drawn
                .as_ref()
                .map(|drawn| entries::message_body(i, &row.key, drawn, &HashSet::new(), |_, _| {}, &self.selection, &Looks::none(), cx));
            if let Some(drawn) = drawn {
                if m.kind == MessageKind::User {
                    // (What it answers, over it: the result may be far above.)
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
                                .child(starts(author.map(|p| face(p, FACE, cx))))
                                .children(author.map(|p| label(p.name.clone())))
                                .child(note(m.time_words.clone(), cx)),
                        )
                        .child(div().pl(WORDS).child(words_of(div()).child(drawn)))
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
                    .child(starts(mark.or_else(|| author.filter(|_| m.kind == MessageKind::Added).map(|p| face(p, FACE, cx)))))
                    .child(words_of(row.text(&m.text, &self.selection)).text_ui(T::Caption).text_color(cx.theme().colors.text_muted))
                    .child(note(m.time_words.clone(), cx))
                    .into_any_element()
            }
        } else if let (Some(m), Some(Drawn::Assistant(step))) = (&row.message, &row.drawn)
            && let Some(result) = result_of(d, m)
        {
            let words = |n, quiet| entries::step_words(&row.key, step, n, quiet, &self.selection, &Looks::none());
            let by = bot(d, &result.leader).filter(|_| !result.fallback);
            let newer = result.newer.as_ref().and_then(|id| self.rows.iter().position(|r| r.result.as_ref() == Some(id)));
            let head = line()
                .flex_wrap()
                .child(starts(by.map(|p| face(p, FACE, cx))))
                .children(by.map(|p| label(p.name.clone())))
                .child(note("Result", cx))
                .child(note(m.time_words.clone(), cx))
                .when_some(newer, |r, at| {
                    let list = self.list.clone();
                    let button = Button::new("group-chat-newer", "Newer result").ghost().icon(I::ArrowDown).size(ButtonSize::Small);
                    r.child(div().flex_1())
                        .child(button.on_click(move |_, _, _| list.list_state().scroll_to(gpui::ListOffset { item_ix: at, offset_in_item: px(0.) })))
                });
            let details = col().gap(S3).children(row.facts.iter().map(|(title, pieces)| {
                let title = label(*title).text_color(cx.theme().colors.text_muted);
                let body = col().children(pieces.iter().enumerate().map(|(n, piece)| self.piece(d, piece, n == 0, words(piece.words, piece.quiet), cx)));
                if compact {
                    col().gap(S1).child(title).child(body)
                } else {
                    line()
                        .items_start()
                        .child(title.w(kuvo_ui::theme::scaled(px(122.))).flex_none())
                        .child(body.flex_1())
                }
            }));
            let footer = result.note.as_ref().map(|n| {
                let (id, chat) = (n.item.clone(), view.clone());
                // (Its words start where the card's do.)
                line().ml(-S2).child(
                    Button::new("group-chat-item", n.words.clone())
                        .ghost()
                        .icon(I::Queue)
                        .size(ButtonSize::Small)
                        .on_click(move |_, _, cx| chat.update(cx, |_, cx| cx.emit(Event::Item(id.clone())))),
                )
            });
            let card = (!row.facts.is_empty() || footer.is_some()).then(|| {
                Card::new().selector("group-chat-result").child(details).children(footer)
            });
            col()
                .gap(S2)
                .child(head)
                .child(div().pl(WORDS).child(words_of(div()).children(words(0, false))))
                .children(card.map(|card| div().pl(WORDS).child(card)))
                .into_any_element()
        } else {
            return div().into_any_element();
        };
        let body = if self.poster(row, d).is_some() { self.with_steps(&row.key, body, view, cx) } else { body };
        let selector = row.key.clone();
        entries::frame(i, &row.key, div().debug_selector(move || selector).child(body).into_any_element(), row.key == STATUS)
    }

    /// What the chat does, with the way on without whoever it waits for. While their turn shows what
    /// it does, that comes under the pointer.
    fn status(&self, d: &GroupChatDetail, view: &Entity<Self>, cx: &App) -> AnyElement {
        const GROUP: &str = "group-chat-status-row";
        let data = self.data.read(cx);
        let way = self.way_on(d, view).filter(|_| data.fresh());
        let quiet = data.waits(d).is_none() && d.summary.attention.is_none();
        // (In a narrow window the way on goes under the words, in line with them.)
        line()
            .group(GROUP)
            .w_full()
            .when(!quiet, |v| v.flex_wrap())
            .child(div().when(quiet, |v| v.flex_1()).when(!quiet, |v| v.flex_auto()).min_w_0().child(data.status(d, cx)))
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

    /// One piece of a result's part, `first` in it or not.
    fn piece(&self, d: &GroupChatDetail, piece: &Piece, first: bool, words: Option<AnyElement>, cx: &App) -> Div {
        let end = match &piece.end {
            End::Nothing => None,
            End::WaitsForYou => Some(kuvo_ui::ask::waits_mark("group-chat-waits-for-you".into(), cx)),
            End::Says(words) => Some(note(words.clone(), cx).into_any_element()),
            End::Said(at) => Some(note(format!("· {at}"), cx).into_any_element()),
        };
        let beside = matches!(piece.end, End::Said(_));
        line()
            .items_start()
            .when(!first, |v| v.pt(if piece.close { S1 } else { S3 }))
            .children(piece.who.as_ref().map(|id| {
                let who = person(d, id).filter(|_| !piece.quiet);
                div().w(S5).flex_none().pt(S0_5).children(who.map(|p| face(p, S5, cx)))
            }))
            .child(div().min_w_0().when(!beside, |v| v.flex_1()).children(words))
            .children(end.map(|end| div().flex_none().pt(S0_5).child(end)))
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
    fn units_of(&self, row: &Row) -> Vec<Unit> {
        row.units().into_iter().chain(self.steps.units(&row.key)).collect()
    }
    fn selected_text(&self) -> String {
        self.selection.text(&self.rows, |r| &r.key, |r| self.units_of(r), false)
    }
    fn clipboard_text(&self) -> String {
        self.selection.clipboard_text(&self.rows, |r| &r.key, |r| self.units_of(r))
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
            selection::copy_to_clipboard(this.selection.text(&this.rows, |r| &r.key, |r| this.units_of(r), true), cx);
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
