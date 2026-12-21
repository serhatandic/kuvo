use super::*;
use crate::{
    composer::dock::{self, Transcript},
    entries,
    pictures::Looks,
};
use kuvo_box::messages::{Message as Drawn, Time, UserMessage};
use kuvo_ui::{
    chat_list::chat_list,
    menu::{Menu, MenuEntry},
    selection::{self, Lead, SelectableText, SelectionState, Unit, UnitId},
};

const STATUS: &str = "group-chat-status";

#[derive(PartialEq)]
pub(super) struct Row {
    key: String,
    message: Option<Message>,
    user: Option<Drawn>,
    facts: Vec<(String, String)>,
}
impl Row {
    fn units(&self) -> Vec<Unit> {
        if let Some(user) = &self.user {
            return entries::message_units(user, &HashSet::new(), None);
        }
        if let Some(m) = &self.message {
            return vec![Unit::new(&[0], m.text.clone(), Lead::Paragraph)];
        }
        self.facts
            .iter()
            .enumerate()
            .map(|(i, (_, words))| Unit::new(&[i as u32], words.clone(), Lead::Paragraph))
            .collect()
    }
    fn text(&self, i: usize, words: &str, selection: &SelectionState) -> Div {
        div().text_ui(T::Body).min_w_0().child(
            SelectableText::new(("group-chat-text", i), words.to_owned()).selectable(Some((selection.clone(), UnitId::new(self.key.clone(), &[i as u32])))),
        )
    }
}
impl Chat {
    pub(super) fn sync_rows(&mut self, cx: &App) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let mut rows: Vec<_> = data
            .messages
            .iter()
            .filter(|m| m.kind != MessageKind::Result || d.result.is_none())
            .map(|m| {
                let key = format!("group-chat-message-{}", m.sequence);
                let user = (m.kind == MessageKind::User).then(|| {
                    Drawn::User(UserMessage {
                        id: key.clone(),
                        time: Time {
                            created: m.at.as_f64().unwrap_or_default(),
                            completed: None,
                        },
                        text: m.text.clone(),
                        files: vec![],
                        metadata: None,
                        read_parts: None,
                        can_edit: false,
                        attachments: m.sequence.as_u64().and_then(|n| self.files.get(&n).cloned()),
                    })
                });
                Row {
                    key,
                    message: Some(m.clone()),
                    user,
                    facts: vec![],
                }
            })
            .collect();
        if let Some(result) = &d.result {
            let mut facts = vec![(String::new(), result.summary.clone())];
            for item in &result.decided {
                let title = if item.recommendation { "Recommended" } else { "Decided" };
                let mut text = item.text.clone();
                if !item.why.is_empty() {
                    text.push('\n');
                    text.push_str(&item.why);
                }
                facts.push((title.into(), text));
            }
            for item in &result.open {
                let words = std::iter::once(&item.question)
                    .chain(item.positions.iter())
                    .chain(item.missing.iter())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                facts.push(("Still open".into(), words));
            }
            if result.tasks.is_empty() {
                facts.push(("Who does what".into(), "No work assigned.".into()));
            }
            for task in &result.tasks {
                let name = person(d, &task.member).map_or("Member", |p| p.name.as_str());
                let mut words = format!("{name} · {}\n{}", task.task, task.words);
                for id in &task.depends_on {
                    if let Some(first) = result.tasks.iter().find(|t| &t.id == id) {
                        words.push_str(&format!("\nAfter {}", first.task));
                    }
                }
                facts.push(("Who does what".into(), words));
            }
            rows.push(Row {
                key: format!("group-chat-result-{}", result.id),
                message: None,
                user: None,
                facts,
            });
        }
        self.selection.set_rows(rows.iter().map(|r| r.key.as_str()));
        // Keep one stable final row outside the selectable message history.
        if d.result.is_none() {
            rows.push(Row { key: STATUS.into(), message: None, user: None, facts: vec![] });
        }
        self.list.sync_rows(
            &self.rows,
            &rows,
            |r| r.key.as_str(),
            |a, b| self.rows[a] != rows[b] || rows[b].message.is_none(),
        );
        self.rows = rows;
    }
    fn row(&self, i: usize, view: &Entity<Self>, compact: bool, cx: &App) -> AnyElement {
        let Some(row) = self.rows.get(i) else { return div().into_any_element() };
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return div().into_any_element() };
        let body = if row.key == STATUS {
            data.status(d, cx)
        } else if let Some(user) = &row.user {
            entries::message_body(i, &row.key, user, &HashSet::new(), |_, _| {}, &self.selection, &Looks::none(), cx)
        } else if let Some(m) = &row.message {
            let author = m.author.as_ref().and_then(|id| person(d, id));
            if matches!(m.kind, MessageKind::Speech | MessageKind::Question) {
                col()
                    .gap(S1)
                    .child(
                        line()
                            .flex_wrap()
                            .when_some(author, |v, p| v.child(face(p, S6, cx)).child(label(p.name.clone())))
                            .child(note(m.time_words.clone(), cx)),
                    )
                    .child(row.text(0, &m.text, &self.selection).pl(S8))
                    .into_any_element()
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
                        row.text(0, &m.text, &self.selection)
                            .text_ui(T::Caption)
                            .text_color(cx.theme().colors.text_muted),
                    )
                    .child(note(m.time_words.clone(), cx))
                    .into_any_element()
            }
        } else if let Some(result) = &d.result {
            let head = line()
                .flex_wrap()
                .when_some(leader(d).filter(|_| !result.fallback), |r, p| {
                    r.child(face(p, S6, cx)).child(label(p.name.clone()))
                })
                .child(note("Group chat result", cx))
                .child(note(d.status.clone(), cx))
                .child(note(d.summary.time_words.clone(), cx));
            let details = col().gap(S3).children(row.facts.iter().enumerate().skip(1).map(|(i, (title, words))| {
                let label = label(title.clone()).text_color(cx.theme().colors.text_muted);
                let body = row.text(i, words, &self.selection);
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
            if data.fresh() && d.actions.start_work {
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
                .child(row.text(0, &result.summary, &self.selection).pl(S8))
                .child(Card::new().selector("group-chat-result").child(details).child(footer))
                .when(!data.fresh(), |v| v.child(data.status(d, cx)))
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
        let Some((start, end)) = self.selection.range() else {
            return String::new();
        };
        selection::copy_text(
            &self.selection.order(),
            self.rows.iter().map(|r| (SharedString::from(r.key.clone()), r.units())),
            &start,
            &end,
        )
    }
}
impl Transcript for Chat {
    fn selection(&self) -> &SelectionState {
        &self.selection
    }
    fn copy(&mut self, _: &selection::Copy, _: &mut Window, cx: &mut Context<Self>) {
        selection::copy_to_clipboard(self.selected_text(), cx);
    }
    fn select_all(&mut self, _: &selection::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if let (Some(a), Some(b)) = (self.rows.first(), self.rows.iter().rfind(|r| r.key != STATUS)) {
            self.selection.select_all(&a.key, &b.key);
            cx.notify();
        }
    }
    fn menu(view: &Entity<Self>, _: &mut Window, cx: &mut App) -> Entity<Menu> {
        let text = view.read(cx).selected_text();
        let view = view.clone();
        cx.new(|cx| {
            Menu::new(cx)
                .entry(
                    MenuEntry::new("Copy")
                        .disabled(text.is_empty())
                        .on_select(move |_, cx| selection::copy_to_clipboard(text.clone(), cx)),
                )
                .entry(MenuEntry::new("Select All").on_select(move |w, cx| view.update(cx, |v, cx| v.select_all(&selection::SelectAll, w, cx))))
        })
    }
}
