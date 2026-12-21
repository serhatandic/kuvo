use super::*;
use super::{projection::Projection, transcript::Row};
use crate::accessibility::announce;
use crate::composer::{Composer, ComposerEvent, Target, dock};
use kuvo_box::mentions::{BotFace, Mention};
use kuvo_ui::{PickerItem, PickerList, chat_list::ChatListState, selection::SelectionState};

fn member_id(p: &Person) -> &str {
    match &p.member {
        Member::Bot(id) => &id.bot,
        Member::Session(id) => &id.session,
    }
}

fn mention(m: &Participant) -> Mention {
    let p = &m.person;
    Mention {
        text: format!("@{}", p.name),
        title: p.name.clone(),
        detail: Some(role(p)),
        kind: if matches!(p.member, Member::Bot(_)) { "bot" } else { "session" }.into(),
        session: Some(member_id(p).into()),
        bot: bot_look(p).map(|look| BotFace {
            id: member_id(p).into(),
            look,
        }),
    }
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
    /// Quote over a selection, and its reply box.
    pub(super) quoting: crate::quote_reply::Quoting,
    pub(super) composer: Entity<Composer>,
    pub(super) computer: Option<String>,
    pub(super) files: HashMap<u64, Vec<kuvo_box::attachments::Said>>,
    search: Entity<TextField>,
    roster: bool,
    focus_next: bool,
    highlighted: usize,
    viewed: u64,
    sending: Option<ClientCommand>,
    stopping: Option<ClientCommand>,
    pub(super) starting: Option<ClientCommand>,
    retry: Option<ClientCommand>,
    error: Option<String>,
    last_status: Option<String>,
    last_result: Option<String>,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<Event> for Chat {}
impl Focusable for Chat {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self
            .data
            .read(cx)
            .detail
            .as_ref()
            .is_some_and(|d| d.summary.state == GroupChatState::Closed)
        {
            self.transcript.clone()
        } else {
            self.composer.focus_handle(cx)
        }
    }
}

impl Chat {
    pub fn new(client: BoxClient, group_chat: Reference, live: bool, cx: &mut Context<Self>) -> Self {
        let id = key(&group_chat);
        let data = cx.new(|_| Projection::new(client.clone(), group_chat, live, true));
        let composer = cx.new(|cx| Composer::new(client.clone(), Target::GroupChat { id }, live, cx));
        composer.update(cx, |composer, cx| composer.set_docked(true, cx));
        let search = cx.new(|cx| TextField::new(cx).placeholder("Find a member…").tab_stop());
        let subscriptions = vec![
            cx.observe(&data, |v: &mut Self, _, cx| v.changed(cx)),
            cx.subscribe(&composer, |v: &mut Self, _, event: &ComposerEvent, cx| match event {
                ComposerEvent::Submitted => v.send(cx),
                ComposerEvent::StopRequested => v.stop(cx),
                _ => {}
            }),
            cx.subscribe(&search, |v: &mut Self, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Cancel => v.dismiss(cx),
                TextFieldEvent::Changed => {
                    v.highlighted = 0;
                    cx.notify();
                }
                TextFieldEvent::Submit(_) => v.dismiss(cx),
            }),
        ];
        Self {
            client,
            live,
            shown: false,
            data,
            composer,
            computer: None,
            files: HashMap::new(),
            search,
            roster: false,
            focus_next: false,
            highlighted: 0,
            viewed: 0,
            sending: None,
            stopping: None,
            starting: None,
            retry: None,
            error: None,
            last_status: None,
            last_result: None,
            rows: vec![],
            selection: SelectionState::new(),
            list: ChatListState::new(0, cx),
            transcript: cx.focus_handle().tab_stop(true),
            quoting: Default::default(),
            _subscriptions: subscriptions,
        }
    }
    pub fn title(&self, cx: &App) -> Option<String> {
        Some(self.data.read(cx).detail.as_ref()?.summary.name.clone())
    }
    pub fn keep(&self, cx: &App) -> bool {
        !self.message(cx).is_empty() || self.composer.read(cx).replying_to().is_some() || self.sending.is_some() || self.stopping.is_some() || self.starting.is_some() || self.error.is_some()
    }
    pub fn show(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.shown {
            return;
        }
        self.shown = on;
        self.roster = false;
        self.composer.update(cx, |c, cx| c.set_shown(on, cx));
        self.data.update(cx, |v, cx| if on { v.read(cx) } else { v.pause(cx) });
    }
    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.sync_rows(cx);
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let name = leader(d).map_or("the leader", |p| &p.name);
        let placeholder = if d.summary.state == GroupChatState::AwaitingPurpose {
            format!("What should {name} and the group work on?")
        } else {
            format!("Message {name} or @mention a member…")
        };
        let closed = d.summary.state == GroupChatState::Closed;
        let mut viewed = None;
        if self.shown && self.live {
            let status = data.status_words(d);
            if data.fresh()
                && let Some(result) = &d.result
            {
                if self.last_result.as_ref() != Some(&result.id) {
                    announce(&format!("{}. {}", status, kuvo_ui::markdown::plain_text(&result.summary)));
                    self.last_result = Some(result.id.clone());
                }
            } else if self.last_status.as_ref() != Some(&status) {
                announce(&status);
            }
            self.last_status = Some(status);
        }
        if self.shown && data.fresh() {
            if d.actions.viewed
                && let Some(last) = data.messages.last()
                && let Some(n) = last.sequence.as_u64()
                && n > self.viewed
            {
                self.viewed = n;
                viewed = Some(Viewed {
                    operation: BoxClient::new_id(),
                    group_chat: data.group_chat.clone(),
                    through: last.sequence.clone(),
                });
            }
        }
        let deliveries = d.deliveries.clone();
        let members = d.members.iter().filter(|m| m.admission == Admission::Joined).map(mention).collect();
        let running = !closed && d.summary.state != GroupChatState::AwaitingPurpose;
        self.composer.update(cx, |c, cx| {
            c.set_placeholder(placeholder.into(), cx);
            c.set_group_chat_members(members, cx);
            c.set_running(running, cx);
            c.field().update(cx, |f, cx| f.set_read_only(closed, cx));
        });
        for receipt in deliveries {
            if receipt.status != DeliveryStatus::Pending {
                self.received(receipt, cx);
            }
        }
        if let Some(mark) = viewed {
            let client = self.client.clone();
            let send = move || client.group_chat_command(&ClientCommand::Viewed(mark));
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
    fn open(&mut self, cx: &mut Context<Self>) {
        self.highlighted = 0;
        self.roster = true;
        self.search.update(cx, |f, cx| f.set_text("", cx));
        self.focus_next = true;
        cx.notify();
    }
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.roster) {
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
            .filter(|m| format!("{} {}", m.person.name, role(&m.person)).to_lowercase().contains(&query))
            .collect()
    }
    // Paths belong to this computer. Only the file name and location go into public history.
    fn message(&self, cx: &App) -> String {
        let composer = self.composer.read(cx);
        let mut text = composer.text(cx);
        let quotes = composer.quotes();
        if !quotes.is_empty() {
            text = kuvo_box::quoting::message(&quotes, &text);
        }
        for path in composer.attached() {
            if !text.is_empty() {
                text.push('\n');
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let computer = self.computer.as_deref().unwrap_or("the sender’s computer");
            text.push_str(&format!("{name} is on {computer}."));
        }
        text
    }
    fn send(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let text = self.message(cx);
        if !data.ready || !d.actions.send || text.trim().is_empty() || self.sending.is_some() || self.roster {
            return;
        }
        let mentions: Vec<_> = self
            .composer
            .read(cx)
            .named_members(cx)
            .into_iter()
            .filter_map(|id| d.members.iter().find(|m| m.admission == Admission::Joined && member_id(&m.person) == id))
            .map(|m| m.person.member.clone())
            .collect();
        let mut send = SendMessage {
            operation: BoxClient::new_id(),
            group_chat: data.group_chat.clone(),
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
                    group_chat: data.group_chat.clone(),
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
                    group_chat: data.group_chat.clone(),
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
        let work = move || client.group_chat_command(&command).map_err(|e| (command, e));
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
            && self.message(cx) == sent.text
        {
            let attached = self.composer.read(cx).attached();
            if !attached.is_empty()
                && let Some(sequence) = receipt.sequence.as_ref().and_then(|n| n.as_u64())
            {
                let files = attached
                    .iter()
                    .map(|path| {
                        let file = kuvo_box::parts::File::at(path);
                        kuvo_box::attachments::Said {
                            name: file.name.unwrap_or_default(),
                            kind: Default::default(),
                            kind_label: None,
                            size: None,
                            file: None,
                            path: Some(path.to_string_lossy().into_owned()),
                            uri: Some(Some(file.uri)),
                            written: None,
                        }
                    })
                    .collect();
                self.files.insert(sequence, files);
                self.sync_rows(cx);
            }
            self.composer.update(cx, |c, cx| c.clear_sent(cx));
        }
        cx.notify();
    }
}

impl Chat {
    fn picker(&self, d: &GroupChatDetail, cx: &mut Context<Self>) -> AnyElement {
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
                PickerItem::new(format!("group-chat-choice-{i}"), title)
                    .leading(face(&p, S6, cx))
                    .detail(desc)
                    .label_selector(format!("group-chat-choice-{i}"))
                    .on_click(cx.listener(|v, _, _, cx| v.dismiss(cx)))
            })
            .collect::<Vec<_>>();
        PickerList::new("group-chat-picker")
            .search(SearchField::new("group-chat-search", &self.search))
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

    pub(super) fn members(&self, faces: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        use gpui::MouseButton;
        use kuvo_ui::menu::OwnTrigger;
        let trigger = OwnTrigger::new();
        let button = Button::new("group-chat-members", "")
            .leading(faces)
            .ghost()
            .size(ButtonSize::Small)
            .tooltip("Members")
            .selected(self.roster)
            .on_click(cx.listener(|v, _, _, cx| if v.roster { v.dismiss(cx) } else { v.open(cx) }));
        let popover = self.data.read(cx).detail.clone().filter(|_| self.roster).map(|d| {
            let card = div()
                .id("group-chat-members-popover")
                .occlude()
                .w(px(320.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(trigger.outside(cx.listener(|v, _, _, cx| v.dismiss(cx))))
                .capture_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, _, cx| {
                    let last = v.matches(cx).len().saturating_sub(1);
                    match e.keystroke.key.as_str() {
                        "up" => v.highlighted = v.highlighted.saturating_sub(1),
                        "down" => v.highlighted = (v.highlighted + 1).min(last),
                        "escape" => v.dismiss(cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(self.picker(&d, cx));
            crate::session_menu::title_anchored_popover(card.into_any_element())
        });
        div()
            .relative()
            .flex_none()
            .child(trigger.around(div().debug_selector(|| "group-chat-roster".into()).child(button)))
            .children(popover)
            .into_any_element()
    }

    fn notices(&self, d: &GroupChatDetail, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let data = self.data.read(cx);
        let mut out = vec![];
        if let Some(why) = &data.problem {
            out.push(Projection::retry(&self.data, why));
        }
        if let Some(why) = &self.error {
            let mut notice = Notice::inline("group-chat-command-error", Tone::Warning, why.clone()).callout();
            if let Some(command) = self.retry.clone().filter(|command| match command {
                ClientCommand::Stop(_) => data.ready && d.actions.stop,
                ClientCommand::StartWork(c) => {
                    data.fresh() && d.actions.start_work && c.revision == d.summary.revision && d.result.as_ref().is_some_and(|r| r.id == c.result_id)
                }
                ClientCommand::Send(c) => data.ready && d.actions.send && c.text == self.message(cx),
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
            out.push(Notice::inline("group-chat-pending", Tone::Info, words).callout().into_any_element());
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
            let focus = if self.roster {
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
                None => LoadingLabel::new("group-chat-loading", "Loading group chat…").fill().into_any_element(),
            };
        };
        let compact = window.viewport_size().width < kuvo_ui::theme::scaled(px(1080.)) || kuvo_ui::theme::TextSize::of(cx).scale() > 1.;
        let closed = d.summary.state == GroupChatState::Closed;
        let main = col().size_full().debug_selector(|| "group-chat-page".into());
        let waiting = d.summary.state == GroupChatState::AwaitingPurpose && self.data.read(cx).messages.is_empty();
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
                        .child(Empty::new("group-chat-waiting", "What Would You Like to Work On?").quiet().then(format!(
                            "Send a question or task. {name} will invite anyone else it needs and write up the result."
                        ))),
                )
                .child(self.data.read(cx).status(&d, cx))
                .into_any_element()
        } else {
            self.transcript(compact, cx)
        };
        let over = self.notices(&d, cx);
        let dock = if closed && over.is_empty() && self.message(cx).is_empty() {
            div().absolute().h_0().into_any_element()
        } else {
            let footer = if closed {
                col()
                    .when(!self.message(cx).is_empty(), |v| {
                        v.child(
                            Card::new()
                                .selector("group-chat-unsent")
                                .dense()
                                .child(label("Unsent draft"))
                                .child(self.composer.read(cx).field().clone()),
                        )
                    })
                    .into_any_element()
            } else {
                let row = self.composer.update(cx, |c, cx| c.row(Vec::new(), window, cx));
                dock::with_row(self.composer.clone(), row)
            };
            dock::dock("group-chat-dock", &self.list, over, footer, cx)
        };
        main.child(div().relative().flex_1().min_h_0().child(self.list.docked(body, dock)))
            .children(self.selection_card(cx))
            .children(self.quoting.reply_box(&self.selection, &self.composer, cx))
            .into_any_element()
    }
}
