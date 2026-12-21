use super::*;
use super::{projection::Projection, transcript::Row};
use crate::accessibility::announce;
use kuvo_ui::{PickerItem, PickerList, chat_list::ChatListState, selection::SelectionState};
use std::ops::Range;

#[derive(Clone, PartialEq)]
enum Picker {
    Roster,
    Address(Range<usize>),
}

pub(super) struct Chat {
    client: BoxClient,
    live: bool,
    shown: bool,
    pub(super) data: Entity<Projection>,
    pub(super) list: ChatListState,
    pub(super) selection: SelectionState,
    pub(super) rows: Vec<Row>,
    pub(super) transcript: FocusHandle,
    field: Entity<TextField>,
    search: Entity<TextField>,
    picker: Option<Picker>,
    focus_next: bool,
    highlighted: usize,
    draft: String,
    mentions: Vec<(Range<usize>, Member)>,
    viewed: u64,
    sending: Option<ClientCommand>,
    stopping: Option<ClientCommand>,
    pub(super) starting: Option<ClientCommand>,
    retry: Option<ClientCommand>,
    error: Option<String>,
    last_speaker: Option<Member>,
    last_result: Option<String>,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<Event> for Chat {}
impl Focusable for Chat {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.data.read(cx).detail.as_ref().is_some_and(|d| d.summary.state == RoomState::Closed) {
            self.transcript.clone()
        } else {
            self.field.focus_handle(cx)
        }
    }
}

impl Chat {
    pub fn new(client: BoxClient, room: Reference, live: bool, cx: &mut Context<Self>) -> Self {
        let data = cx.new(|_| Projection::new(client.clone(), room, live, true));
        let field = cx.new(|cx| TextField::new(cx).multi_line(1, 6).bare().submits_on_enter(true).tab_stop());
        let search = cx.new(|cx| TextField::new(cx).placeholder("Find a member…").tab_stop());
        let subscriptions = vec![
            cx.observe(&data, |v: &mut Self, _, cx| v.changed(cx)),
            cx.subscribe(&field, |v: &mut Self, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Submit(_) => v.send(cx),
                TextFieldEvent::Changed => v.edited(cx),
                TextFieldEvent::Cancel => v.dismiss(cx),
            }),
            cx.subscribe(&search, |v: &mut Self, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Cancel => v.dismiss(cx),
                TextFieldEvent::Changed => {
                    v.highlighted = 0;
                    cx.notify();
                }
                TextFieldEvent::Submit(_) => {
                    if let Some(p) = v.matches(cx).into_iter().nth(v.highlighted).map(|m| m.person.clone()) {
                        v.pick(&p, cx);
                    }
                }
            }),
        ];
        Self {
            client,
            live,
            shown: false,
            data,
            field,
            search,
            picker: None,
            focus_next: false,
            highlighted: 0,
            draft: String::new(),
            mentions: vec![],
            viewed: 0,
            sending: None,
            stopping: None,
            starting: None,
            retry: None,
            error: None,
            last_speaker: None,
            last_result: None,
            rows: vec![],
            selection: SelectionState::new(),
            list: ChatListState::new(0, cx),
            transcript: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }
    pub fn title(&self, cx: &App) -> Option<String> {
        Some(self.data.read(cx).detail.as_ref()?.summary.name.clone())
    }
    pub fn keep(&self, cx: &App) -> bool {
        !self.field.read(cx).text().is_empty() || self.sending.is_some() || self.stopping.is_some() || self.starting.is_some() || self.error.is_some()
    }
    pub fn show(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.shown {
            return;
        }
        self.shown = on;
        self.picker = None;
        self.data.update(cx, |v, cx| if on { v.read(cx) } else { v.pause(cx) });
    }
    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.sync_rows(cx);
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let name = leader(d).map_or("the leader", |p| &p.name);
        let placeholder = if d.summary.state == RoomState::AwaitingPurpose {
            format!("What should {name} and the room work on?")
        } else {
            format!("Message {name} or @mention a member…")
        };
        let closed = d.summary.state == RoomState::Closed;
        if closed && matches!(self.picker, Some(Picker::Address(_))) {
            self.picker = None;
            self.focus_next = true;
        }
        let mut viewed = None;
        if self.shown && data.fresh() {
            let result = d.result.as_ref().map(|r| r.id.clone());
            if self.live
                && result != self.last_result
                && let Some(result) = &d.result
            {
                announce(&format!("{}. {}", d.status, result.summary));
            } else if self.live && d.speaker != self.last_speaker && d.speaker.is_some() {
                announce(&d.status);
            }
            self.last_speaker = d.speaker.clone();
            self.last_result = result;
            if d.actions.viewed
                && let Some(last) = data.messages.last()
                && let Some(n) = last.sequence.as_u64()
                && n > self.viewed
            {
                self.viewed = n;
                viewed = Some(Viewed {
                    operation: BoxClient::new_id(),
                    room: data.room.clone(),
                    through: last.sequence.clone(),
                });
            }
        }
        let deliveries = d.deliveries.clone();
        self.field.update(cx, |f, cx| {
            f.set_placeholder(placeholder);
            f.set_read_only(closed, cx);
            cx.notify();
        });
        for receipt in deliveries {
            if receipt.status != DeliveryStatus::Pending {
                self.received(receipt, cx);
            }
        }
        if let Some(mark) = viewed {
            let client = self.client.clone();
            let send = move || client.room_command(&ClientCommand::Viewed(mark));
            if self.live {
                cx.background_executor()
                    .spawn(async move {
                        let _ = send();
                    })
                    .detach();
            } else {
                let _ = send();
            }
        }
    }
    fn edited(&mut self, cx: &mut Context<Self>) {
        let field = self.field.read(cx);
        let text = field.text();
        if text == self.draft {
            return;
        }
        // Only picker insertions have identities. Move their byte ranges
        // around an edit, dropping any token the edit touched.
        let prefix = self.draft.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count();
        let suffix = self
            .draft
            .bytes()
            .rev()
            .zip(text.bytes().rev())
            .take_while(|(a, b)| a == b)
            .count()
            .min(self.draft.len().min(text.len()) - prefix);
        let delta = text.len() as isize - self.draft.len() as isize;
        self.mentions.retain_mut(|(range, _)| {
            if range.end <= prefix {
                return true;
            }
            if range.start >= self.draft.len() - suffix {
                *range = range.start.saturating_add_signed(delta)..range.end.saturating_add_signed(delta);
                return true;
            }
            false
        });
        self.draft = text.to_owned();
        if text.len() - prefix - suffix == 1 && text.as_bytes()[prefix] == b'@' && field.selection().end == prefix + 1 {
            self.open(Picker::Address(prefix..prefix + 1), cx);
        }
        cx.notify();
    }
    fn open(&mut self, picker: Picker, cx: &mut Context<Self>) {
        self.highlighted = 0;
        self.picker = Some(picker);
        self.search.update(cx, |f, cx| f.set_text("", cx));
        self.focus_next = true;
        cx.notify();
    }
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.focus_next = true;
            cx.notify();
        }
    }
    fn matches<'a>(&self, cx: &'a App) -> Vec<&'a Participant> {
        let query = self.search.read(cx).text().to_lowercase();
        self.data
            .read(cx)
            .detail
            .iter()
            .flat_map(|d| &d.members)
            .filter(|m| self.picker == Some(Picker::Roster) || m.admission == Admission::Joined)
            .filter(|m| format!("{} {}", m.person.name, role(&m.person)).to_lowercase().contains(&query))
            .collect()
    }
    fn pick(&mut self, p: &Person, cx: &mut Context<Self>) {
        if let Some(Picker::Address(range)) = self.picker.clone() {
            if self.field.read(cx).text().get(range.clone()).is_none() {
                self.dismiss(cx);
                return;
            }
            let token = format!("@{}", p.name);
            self.field.update(cx, |f, cx| {
                f.select_range(range.clone(), cx);
                f.replace_selection(&format!("{token} "), cx);
            });
            self.edited(cx);
            self.mentions.push((range.start..range.start + token.len(), p.member.clone()));
            self.mentions.sort_by_key(|(r, _)| r.start);
        }
        self.dismiss(cx);
    }
    fn send(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let text = self.field.read(cx).text().to_owned();
        if !data.ready || !d.actions.send || text.trim().is_empty() || self.sending.is_some() || self.picker.is_some() {
            return;
        }
        let mentions: Vec<_> = self.mentions.iter().map(|(_, id)| id.clone()).collect();
        let mut send = SendMessage {
            operation: BoxClient::new_id(),
            room: data.room.clone(),
            text,
            mentions: (!mentions.is_empty()).then_some(mentions),
        };
        if let Some(ClientCommand::Send(old)) = &self.retry
            && old.text == send.text
            && old.mentions == send.mentions
        {
            send.operation = old.operation.clone();
        }
        self.write(ClientCommand::Send(send), cx);
    }
    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        if data.fresh()
            && d.actions.start_work
            && self.starting.is_none()
            && let Some(result) = &d.result
        {
            self.write(
                ClientCommand::StartWork(StartWork {
                    room: data.room.clone(),
                    operation: BoxClient::new_id(),
                    result_id: result.id.clone(),
                    revision: d.summary.revision.clone(),
                }),
                cx,
            );
        }
    }
    fn stop(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        if data.ready && data.detail.as_ref().is_some_and(|d| d.actions.stop) && self.stopping.is_none() {
            self.write(
                ClientCommand::Stop(Stop {
                    room: data.room.clone(),
                    operation: BoxClient::new_id(),
                }),
                cx,
            );
        }
    }
    fn write(&mut self, command: ClientCommand, cx: &mut Context<Self>) {
        let command = match (&self.retry, &command) {
            (Some(ClientCommand::Stop(old)), ClientCommand::Stop(_)) => ClientCommand::Stop(old.clone()),
            (Some(ClientCommand::StartWork(old)), ClientCommand::StartWork(new))
                if old.result_id == new.result_id && old.revision == new.revision =>
            {
                ClientCommand::StartWork(old.clone())
            }
            _ => command,
        };
        match &command {
            ClientCommand::Send(_) => {
                self.sending = Some(command.clone());
                self.list.jump_to_latest();
            }
            ClientCommand::Stop(_) => self.stopping = Some(command.clone()),
            ClientCommand::StartWork(_) => self.starting = Some(command.clone()),
            _ => return,
        }
        self.retry = None;
        self.error = None;
        cx.notify();
        let client = self.client.clone();
        let work = move || client.room_command(&command).map_err(|e| (command, e));
        if self.live {
            cx.spawn(async move |this, cx| {
                let answer = cx.background_executor().spawn(async move { work() }).await;
                this.update(cx, |v, cx| v.answer(answer, cx)).ok();
            })
            .detach();
        } else {
            self.answer(work(), cx);
            self.data.update(cx, |v, cx| v.read(cx));
        }
    }
    fn take(&mut self, operation: &str) -> Option<ClientCommand> {
        for slot in [&mut self.sending, &mut self.stopping, &mut self.starting, &mut self.retry] {
            let id = match slot.as_ref() {
                Some(ClientCommand::Send(c)) => &c.operation,
                Some(ClientCommand::Stop(c)) => &c.operation,
                Some(ClientCommand::StartWork(c)) => &c.operation,
                _ => continue,
            };
            if id == operation {
                return slot.take();
            }
        }
        None
    }
    fn answer(&mut self, answer: Result<ClientReceipt, (ClientCommand, kuvo_box::Error)>, cx: &mut Context<Self>) {
        match answer {
            Ok(receipt) => self.received(receipt, cx),
            Err((command, e)) => {
                let id = match &command {
                    ClientCommand::Send(c) => &c.operation,
                    ClientCommand::Stop(c) => &c.operation,
                    ClientCommand::StartWork(c) => &c.operation,
                    _ => return,
                };
                if self.take(id).is_some() {
                    self.retry = Some(command);
                    self.error = Some(e.to_string());
                }
            }
        }
        cx.notify();
    }
    fn received(&mut self, receipt: ClientReceipt, cx: &mut Context<Self>) {
        if receipt.status == DeliveryStatus::Pending {
            return;
        }
        let Some(command) = self.take(&receipt.operation) else { return };
        self.error = None;
        if receipt.status == DeliveryStatus::Failed {
            self.error = Some(receipt.words.unwrap_or_else(|| "The request failed.".into()));
        } else if let ClientCommand::Send(sent) = command
            && self.field.read(cx).text() == sent.text
        {
            self.mentions.clear();
            self.field.update(cx, |f, cx| f.set_text("", cx));
        }
        cx.notify();
    }
}

impl Chat {
    fn picker(&self, d: &RoomDetail, cx: &mut Context<Self>) -> AnyElement {
        let items = self
            .matches(cx)
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let p = m.person.clone();
                let title = if Some(&p) == leader(d) {
                    format!("{} · Leader", p.name)
                } else {
                    p.name.clone()
                };
                let desc = member_words(m);
                PickerItem::new(format!("room-choice-{i}"), title)
                    .leading(face(&p, S6, cx))
                    .detail(desc)
                    .label_selector(format!("room-choice-{i}"))
                    .on_click(cx.listener(move |v, _, _, cx| v.pick(&p, cx)))
            })
            .collect::<Vec<_>>();
        PickerList::new("room-picker")
            .search(SearchField::new("room-search", &self.search))
            .items(items)
            .highlighted(Some(self.highlighted))
            .empty("No matching members.")
            .max_height(px(260.))
            .footer(
                Button::new("close-picker", "Close")
                    .ghost()
                    .on_click(cx.listener(|v, _, _, cx| v.dismiss(cx))),
            )
            .into_any_element()
    }

    fn header(&self, d: &RoomDetail, compact: bool, cx: &mut Context<Self>) -> Div {
        let data = self.data.read(cx);
        let c = &cx.theme().colors;
        let mut top = line().flex_wrap();
        let question = d.question.as_ref().or(d.purpose.as_ref());
        if let Some(q) = question {
            top = top.child(
                div()
                    .id("room-question")
                    .max_h(T::Body.line_height() * 3.)
                    .overflow_y_scroll()
                    .flex_1()
                    .min_w(S8)
                    .child(prose(q.clone()).medium()),
            );
        }
        let mut head = col()
            .flex_none()
            .gap(S3)
            .px(if compact { S4 } else { S8 })
            .py(S4)
            .border_b_1()
            .border_color(c.border);
        let mut actions = line().flex_wrap();
        if d.summary.state != RoomState::Closed {
            actions = actions.child(
                div().debug_selector(|| "room-stop".into()).child(
                    Button::new("room-stop", "Stop Room")
                        .icon(I::Stop)
                        .size(ButtonSize::Small)
                        .disabled(!data.ready || !d.actions.stop || self.stopping.is_some())
                        .on_click(cx.listener(|v, _, _, cx| v.stop(cx))),
                ),
            );
        }
        let fold = compact || d.members.len() > 3;
        if fold {
            actions = actions.child(
                Button::new("room-roster", "Members")
                    .icon_after(I::ChevronDown)
                    .ghost()
                    .size(ButtonSize::Small)
                    .on_click(cx.listener(|v, _, _, cx| v.open(Picker::Roster, cx))),
            );
        }
        if compact && question.is_some() {
            head = head.child(top);
            top = line().flex_wrap();
        }
        if question.is_none()
            && !fold
            && let Some(p) = leader(d)
        {
            top = top
                .child(face(p, S8, cx))
                .child(
                    col()
                        .child(line().child(label(p.name.clone())).child(note("Leader", cx)))
                        .child(note(role(p), cx)),
                )
                .child(div().flex_1());
        }
        head = head.child(top.child(data.status(d, cx)).child(actions));
        if !fold {
            let members = d
                .members
                .iter()
                .filter(|m| question.is_some() || Some(&m.person) != leader(d))
                .map(|m| {
                    let p = &m.person;
                    line().flex_1().child(face(p, S8, cx)).child(
                        col()
                            .gap(S0_5)
                            .child(
                                line()
                                    .flex_wrap()
                                    .child(label(p.name.clone()))
                                    .when(Some(p) == leader(d), |r| r.child(note("Leader", cx))),
                            )
                            .child(note(member_words(m), cx)),
                    )
                })
                .collect::<Vec<_>>();
            if !members.is_empty() {
                head = head.child(line().gap(S3).children(members));
            }
        }
        head
    }

    fn composer(&self, d: &RoomDetail, cx: &mut Context<Self>) -> AnyElement {
        let name = leader(d).map_or("the leader", |p| &p.name);
        let empty = self.field.read(cx).text().trim().is_empty();
        let mut controls = line().flex_wrap().child(
            Button::new("room-mention", "@")
                .accessible_name("Mention a member")
                .tooltip("Mention a member")
                .ghost()
                .on_click(cx.listener(|v, _, _, cx| v.open(Picker::Address(v.field.read(cx).selection()), cx))),
        );
        if !empty {
            let words = if self.mentions.is_empty() || d.summary.state == RoomState::AwaitingPurpose {
                format!("Everyone can read your message. {name} will respond first.")
            } else {
                "Everyone can read your message.".into()
            };
            controls = controls.child(note(words, cx).flex_1());
        } else {
            controls = controls.child(div().flex_1());
        }
        controls = controls.child(
            div().debug_selector(|| "room-send".into()).child(
                Button::icon_only("room-send", I::ArrowUp, "Send")
                    .pill()
                    .primary()
                    .disabled(!self.data.read(cx).ready || !d.actions.send || empty || self.sending.is_some())
                    .on_click(cx.listener(|v, _, _, cx| v.send(cx))),
            ),
        );
        Card::new()
            .raised()
            .dense()
            .selector("room-composer")
            .child(self.field.clone())
            .child(controls)
            .into_any_element()
    }

    fn notices(&self, d: &RoomDetail, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let data = self.data.read(cx);
        let mut out = vec![];
        if let Some(why) = &data.problem {
            out.push(Projection::retry(&self.data, why));
        } else if !data.fresh() {
            let words = if data.ready && d.actions.send {
                format!(
                    "Showing the last messages from {}. New messages will wait for a connection.",
                    d.summary.host_name
                )
            } else {
                format!("Showing the last messages from {}.", d.summary.host_name)
            };
            out.push(Notice::inline("room-stale", Tone::Warning, words).callout().into_any_element());
        }
        if data.fresh()
            && let Some(wait) = &d.wait
        {
            out.push(
                Notice::inline("room-wait", Tone::Info, wait.reason.clone())
                    .icon(I::Clock)
                    .detail(wait.computer.name.clone())
                    .callout()
                    .into_any_element(),
            );
        }
        if let Some(why) = &self.error {
            let mut notice = Notice::inline("room-command-error", Tone::Warning, why.clone()).callout();
            if let Some(command) = self.retry.clone().filter(|command| match command {
                ClientCommand::Stop(_) => data.ready && d.actions.stop,
                ClientCommand::StartWork(c) => {
                    data.fresh() && d.actions.start_work && c.revision == d.summary.revision && d.result.as_ref().is_some_and(|r| r.id == c.result_id)
                }
                ClientCommand::Send(c) => data.ready && d.actions.send && c.text == self.field.read(cx).text(),
                _ => false,
            }) {
                notice = notice.action("Retry", cx.listener(move |v, _, _, cx| v.write(command.clone(), cx)));
            }
            out.push(notice.into_any_element());
        }
        let pending = if self.stopping.is_some() {
            Some(format!("Stop requested. Waiting for {}.", d.summary.host_name))
        } else if self.sending.is_some() {
            Some(format!("Waiting for {} to confirm your message.", d.summary.host_name))
        } else if self.starting.is_some() {
            Some("Waiting for confirmation…".into())
        } else {
            None
        };
        if let Some(words) = pending {
            out.push(Notice::inline("room-pending", Tone::Info, words).callout().into_any_element());
        } else {
            out.extend(
                d.deliveries
                    .iter()
                    .filter(|r| r.status != DeliveryStatus::Accepted)
                    .filter_map(|r| r.words.as_ref())
                    .enumerate()
                    .map(|(i, text)| Notice::inline(format!("delivery-{i}"), Tone::Warning, text.clone()).into_any_element()),
            );
        }
        out
    }
}

fn member_words(m: &Participant) -> String {
    let role = role(&m.person);
    let state = m.words.clone().or_else(|| match m.admission {
        Admission::Pending => Some("Waiting to join".into()),
        Admission::Starting => Some("Starting…".into()),
        Admission::Failed => Some("Couldn’t join".into()),
        Admission::Joined if !m.available => Some("Unavailable".into()),
        _ => None,
    });
    state.map_or_else(|| role.clone(), |words| format!("{role} · {words}"))
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_next) {
            let focus = if self.picker.is_some() {
                self.search.focus_handle(cx)
            } else {
                self.focus_handle(cx)
            };
            window.focus(&focus, cx);
        }
        let data = self.data.read(cx);
        let Some(d) = data.detail.clone() else {
            return match &data.problem {
                Some(why) => Projection::retry(&self.data, why),
                None => LoadingLabel::new("room-loading", "Loading room…").fill().into_any_element(),
            };
        };
        let compact = window.viewport_size().width < kuvo_ui::theme::scaled(px(1080.)) || kuvo_ui::theme::TextSize::of(cx).scale() > 1.;
        let closed = d.summary.state == RoomState::Closed;
        let mut main = col()
            .size_full()
            .debug_selector(|| "room-chat".into())
            .child(self.header(&d, compact, cx))
            .capture_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, _, cx| {
                if v.picker.is_none() {
                    return;
                }
                let last = v.matches(cx).len().saturating_sub(1);
                match e.keystroke.key.as_str() {
                    "up" => v.highlighted = v.highlighted.saturating_sub(1),
                    "down" => v.highlighted = (v.highlighted + 1).min(last),
                    "escape" => v.dismiss(cx),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }));
        if self.picker == Some(Picker::Roster) {
            main = main.child(self.picker(&d, cx));
        }
        let waiting = d.summary.state == RoomState::AwaitingPurpose && self.rows.is_empty();
        let body = if waiting {
            let name = leader(&d).map_or("The leader", |p| &p.name);
            col()
                .size_full()
                .items_center()
                .justify_center()
                .gap(S3)
                .pb(self.list.bottom_inset())
                .when_some(leader(&d), |v, p| v.child(face(p, S8 * 2., cx)))
                .child(
                    div()
                        .w_full()
                        .max_w(px(440.))
                        .child(Empty::new("room-waiting", "What Would You Like to Work On?").quiet().then(format!(
                            "Send a question or task. {name} will invite anyone else it needs and write up the result."
                        ))),
                )
                .into_any_element()
        } else {
            self.transcript(compact, cx)
        };
        let mut over = self.notices(&d, cx);
        if matches!(self.picker, Some(Picker::Address(_))) {
            over.push(self.picker(&d, cx));
        }
        let footer = if closed {
            col()
                .when(!self.field.read(cx).text().is_empty(), |v| {
                    v.child(
                        Card::new()
                            .selector("room-unsent")
                            .dense()
                            .child(label("Unsent draft"))
                            .child(self.field.clone()),
                    )
                })
                .into_any_element()
        } else {
            self.composer(&d, cx)
        };
        main.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(body)
                .child(crate::composer::dock::dock("room-dock", &self.list, over, footer, cx)),
        )
        .into_any_element()
    }
}
