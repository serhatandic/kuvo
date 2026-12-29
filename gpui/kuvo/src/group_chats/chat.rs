use super::*;
use super::{projection::Projection, transcript::Row};
use crate::accessibility::announce;
use crate::composer::{Composer, ComposerEvent, Target, dock};
use crate::ask_card::{AskCard, Asker, Beside};
use kuvo_box::{asks::Asks, follow::{Follow, Followed}, mentions::{BotFace, Mention}, messages::Location};
use std::{rc::Rc, sync::{Arc, Mutex}};
use kuvo_ui::{PickerItem, PickerList, chat_list::ChatListState, selection::SelectionState};

pub(super) fn member_id(p: &Person) -> &str {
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

type Answering = Arc<Mutex<Vec<Given>>>;

/// What the member at work asks you, as in its own conversation: read there, and answered there.
struct Asking {
    person: Person,
    session: String,
    /// Once it's known where that conversation is.
    card: Option<Entity<AskCard>>,
    _follow: Option<(Follow<Followed<Asks>>, Task<()>)>,
    _reading: Option<Task<()>>,
}

/// An answer of yours, by its operation, to an ask the chat may still list.
struct Given {
    operation: String,
    ask: String,
    confirmed: bool,
}

pub(super) struct Chat {
    pub(super) client: BoxClient,
    pub(super) live: bool,
    shown: bool,
    pub(super) data: Entity<Projection>,
    pub(super) list: ChatListState,
    pub(super) selection: SelectionState,
    pub(super) rows: Vec<Row>,
    pub(super) working_room: crate::entries::WorkingRoom,
    pub(super) stage: LineStage,
    /// What its faces act.
    pub(super) moments: super::moments::Moments,
    /// Whether its computer was heard, as it was last drawn.
    heard: bool,
    /// The Work Queue items its messages name, as chips.
    pub(super) items: crate::queue::chat_references::ChatReferences,
    pub(super) transcript: FocusHandle,
    /// Quote over a selection, and its reply box.
    pub(super) quoting: crate::quote_reply::Quoting,
    pub(super) composer: Entity<Composer>,
    pub(super) computer: Option<String>,
    search: Entity<TextField>,
    roster: bool,
    focus_next: bool,
    highlighted: usize,
    viewed: u64,
    sending: Option<ClientCommand>,
    stopping: Option<ClientCommand>,
    /// Going on without someone, or with another leader.
    pub(super) moving: Option<ClientCommand>,
    /// What the chat asks you, over the message box.
    pub(super) asks: Entity<AskCard>,
    beside: Beside,
    /// Whoever works for the chat now, while it stands still for you.
    asking: Option<Asking>,
    /// Your answers, until what the chat asks says so too.
    answering: Answering,
    retry: Option<ClientCommand>,
    pub(super) error: Option<String>,
    last_status: Option<String>,
    last_result: Option<String>,
    _subscriptions: Vec<Subscription>,
}
impl Focusable for Chat {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl Chat {
    pub fn new(client: BoxClient, group_chat: Reference, live: bool, cx: &mut Context<Self>) -> Self {
        let id = key(&group_chat);
        let answering = Answering::default();
        let asks = {
            let (answers, chat, waits) = (client.clone(), group_chat.clone(), answering.clone());
            cx.new(|cx| {
                AskCard::new(client.clone(), group_chat.id.clone(), Some(&group_chat.host), cx).beside("group-chat-ask").answered_by(move |ask, answer| {
                    let receipt = answers.answer_group_chat(&chat, ask, answer)?;
                    if receipt.status == DeliveryStatus::Failed {
                        return Err(kuvo_box::Error::BadAnswer(receipt.words.unwrap_or_else(|| "The answer didn’t go through.".into())));
                    }
                    let confirmed = receipt.status != DeliveryStatus::Pending;
                    waits.lock().unwrap().push(Given { operation: receipt.operation, ask: ask.to_owned(), confirmed });
                    Ok(())
                })
            })
        };
        let data = cx.new(|_| Projection::new(client.clone(), group_chat, live, true));
        let composer = cx.new(|cx| Composer::new(client.clone(), Target::GroupChat { id }, live, cx));
        composer.update(cx, |composer, cx| composer.set_docked(true, cx));
        let search = cx.new(|cx| TextField::new(cx).bare().placeholder("Find a member…"));
        let subscriptions = vec![
            cx.observe(&data, |v: &mut Self, _, cx| v.changed(cx)),
            cx.observe(&asks, |_, _, cx| cx.notify()),
            cx.subscribe(&composer, |v: &mut Self, _, event: &ComposerEvent, cx| match event {
                ComposerEvent::Submitted => v.send(cx),
                ComposerEvent::StopRequested => {
                    v.stage.play(Moment::Stopped, cx);
                    v.stop(cx);
                }
                _ => {}
            }),
            cx.subscribe(&search, |v: &mut Self, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Cancel => v.dismiss(cx),
                TextFieldEvent::Changed => {
                    v.highlighted = 0;
                    cx.notify();
                }
                TextFieldEvent::Submit(_) => {
                    let member = v.matches(cx).get(v.highlighted).map(|m| m.person.clone());
                    if let Some(person) = member {
                        v.open_member(&person, cx);
                    }
                }
            }),
        ];
        Self {
            client,
            live,
            shown: false,
            data,
            composer,
            computer: None,
            search,
            roster: false,
            focus_next: false,
            highlighted: 0,
            viewed: 0,
            sending: None,
            stopping: None,
            moving: None,
            asks,
            beside: Default::default(),
            asking: None,
            answering,
            retry: None,
            error: None,
            last_status: None,
            last_result: None,
            rows: vec![],
            working_room: Default::default(),
            stage: LineStage::new(cx),
            moments: Default::default(),
            heard: false,
            items: Default::default(),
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
    pub(super) fn members_open(&self) -> bool {
        self.roster
    }
    pub fn keep(&self, cx: &App) -> bool {
        !self.message(cx).is_empty() || self.composer.read(cx).replying_to().is_some() || self.sending.is_some() || self.stopping.is_some() || self.moving.is_some() || self.error.is_some()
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
        self.act_since(cx);
        self.follow_asking(cx);
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let name = leader(d).map_or("the leader", |p| &p.name);
        let placeholder = if d.summary.state == GroupChatState::AwaitingPurpose {
            format!("What should {name} and the group work on?")
        } else {
            format!("Message {name} or @mention a member…")
        };
        let mut viewed = None;
        if self.shown && self.live {
            let status = data.status_words(d);
            if data.fresh()
                && let Some(result) = d.result.as_ref().filter(|r| self.last_result.as_ref() != Some(&r.id))
            {
                let summary = kuvo_ui::markdown::plain_text(&result.summary);
                announce(&if status.is_empty() { summary } else { format!("{status}. {summary}") });
                self.last_result = Some(result.id.clone());
            } else if !status.is_empty() && self.last_status.as_ref() != Some(&status) {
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
        let mut asks = asks(d);
        {
            let mut answering = self.answering.lock().unwrap();
            answering.retain_mut(|given| {
                let told = deliveries.iter().find(|r| r.operation == given.operation && r.status != DeliveryStatus::Pending);
                given.confirmed |= told.is_some();
                let failed = told.filter(|r| r.status == DeliveryStatus::Failed);
                if let Some(failed) = failed {
                    self.error = failed.words.clone();
                }
                failed.is_none() && asks.asks.iter().any(|ask| ask.id() == given.ask)
            });
            asks.asks.retain(|ask| !answering.iter().any(|given| given.ask == ask.id()));
        }
        let away = (!data.fresh() && !d.actions.send).then(|| data.status_words(d));
        let host = d.summary.host_name.clone();
        let members = d.members.iter().filter(|m| m.admission == Admission::Joined).map(mention).collect();
        let running = match d.summary.state {
            GroupChatState::AwaitingPurpose => false,
            // (Work it handed out may not have begun.)
            GroupChatState::Resting => d.actions.stop,
            _ => true,
        };
        self.composer.update(cx, |c, cx| {
            c.set_placeholder(placeholder.into(), cx);
            c.set_group_chat_members(members, cx);
            c.set_running(running, cx);
        });
        self.asks.update(cx, |card, cx| {
            card.on_computer(Some(host), away, cx);
            card.take(asks, cx);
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
    /// Follows what the member at work asks you, only while its line says it does.
    fn follow_asking(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let person = data.detail.as_ref().filter(|_| self.shown || !self.live).and_then(|d| data.stands_still(d)).cloned();
        let session = person.as_ref().and_then(conversation_of).map(str::to_owned);
        if self.asking.as_ref().map(|asking| &asking.session) == session.as_ref() {
            return;
        }
        self.asking = None;
        let Some((person, session)) = person.zip(session) else { return };
        let (client, asked) = (self.client.clone(), session.clone());
        let place = move || client.where_is(&asked).ok();
        let mut asking = Asking { person, session, card: None, _follow: None, _reading: None };
        if self.live {
            let place = cx.background_executor().spawn(async move { place() });
            asking._reading = Some(cx.spawn(async move |chat, cx| {
                let place = place.await;
                chat.update(cx, |chat, cx| match place {
                    Some(place) => chat.read_asking(place, cx),
                    // (Asked again with what the chat says next.)
                    None => chat.asking = None,
                }).ok();
            }));
            self.asking = Some(asking);
        } else if let Some(place) = place() {
            self.asking = Some(asking);
            self.read_asking(place, cx);
        }
    }
    fn read_asking(&mut self, place: Location, cx: &mut Context<Self>) {
        let Some(asking) = &mut self.asking else { return };
        let session = asking.session.clone();
        let on = match place {
            Location::Here(_) => None,
            Location::Peer { on } => Some(on),
        };
        let owner = on.as_ref().map(|on| on.id.as_str());
        let answers = on.as_ref().map_or_else(|| self.client.clone(), |on| self.client.peer_for_owner(&on.id, &on.name));
        let card = cx.new(|cx| AskCard::new(answers.clone(), session.clone(), owner, cx).beside(format!("group-chat-ask-{}", member_id(&asking.person))));
        card.update(cx, |card, cx| card.on_computer(on.as_ref().map(|on| on.name.clone()), None, cx));
        if self.live {
            let follow = match owner {
                Some(key) => self.client.follow_peer_asks(&session, key),
                None => self.client.follow_asks(&session),
            };
            let (updates, shown) = (follow.updates().clone(), card.clone());
            let task = cx.spawn(async move |chat, cx| {
                while let Ok(update) = updates.recv().await {
                    // (What couldn't be read leaves what was shown: its own conversation says why.)
                    let Followed::Now(asks) = update else { continue };
                    let taken = chat.update(cx, |_, cx| {
                        shown.update(cx, |card, cx| card.take(asks, cx));
                        cx.notify();
                    });
                    if taken.is_err() {
                        break;
                    }
                }
            });
            asking._follow = Some((follow, task));
        } else if let Ok(asks) = answers.asks(&session) {
            card.update(cx, |card, cx| card.take(asks, cx));
        }
        asking.card = Some(card);
        cx.notify();
    }
    /// What's asked over the message box: by the member that stands still for it first.
    fn cards(&self) -> Vec<Entity<AskCard>> {
        self.asking.iter().filter_map(|asking| asking.card.clone()).chain([self.asks.clone()]).collect()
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
    /// Opens a member's own conversation, from the list of members.
    fn open_member(&mut self, p: &Person, cx: &mut Context<Self>) {
        self.dismiss(cx);
        if let Some(session) = conversation_of(p) {
            cx.emit(Event::Session(session.to_owned()));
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
    /// What's typed, after what it replies to.
    fn words(&self, cx: &App) -> String {
        let composer = self.composer.read(cx);
        let (text, quotes) = (composer.text(cx), composer.quotes());
        if quotes.is_empty() { text } else { kuvo_box::quoting::message(&quotes, &text) }
    }
    /// The files with what's typed, for a box that takes them. None: it's older.
    fn files(&self, cx: &App) -> Option<Vec<SendFile>> {
        let files = self.composer.read(cx).attached().iter().map(|path| {
            let file = kuvo_box::parts::File::at(path);
            SendFile { uri: file.uri, name: file.name }
        });
        self.client.advertises(FILES_FEATURE).then(|| files.collect())
    }
    /// An older box takes no files. It's told at least where each one is.
    fn message(&self, cx: &App) -> String {
        let composer = self.composer.read(cx);
        let mut text = self.words(cx);
        let attached = if self.files(cx).is_some() { &[][..] } else { composer.attached() };
        for path in attached {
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
        let files = self.files(cx).filter(|files| !files.is_empty());
        if !data.ready || !d.actions.send || text.trim().is_empty() && files.is_none() || self.sending.is_some() || self.roster {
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
        let pasted = self.composer.read(cx).pasted_for(&self.words(cx), cx);
        let mut send = SendMessage {
            operation: BoxClient::new_id(),
            group_chat: data.group_chat.clone(),
            text,
            mentions: (!mentions.is_empty()).then_some(mentions),
            files,
            pasted: Some(pasted.iter().map(|part| Pasted { start: part.start.into(), end: part.end.into() }).collect()),
        };
        if let Some(ClientCommand::Send(old)) = &self.retry
            && old.text == send.text
            && old.mentions == send.mentions
            && old.files == send.files
        {
            send.operation = old.operation.clone();
        }
        self.write(ClientCommand::Send(send), cx);
    }
    pub(super) fn go_on(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let Some(waiting) = data.detail.as_ref().and_then(|d| d.waiting.as_ref()) else { return };
        let go = GoOn { group_chat: data.group_chat.clone(), operation: BoxClient::new_id(), waiting: waiting.id.clone() };
        self.write(ClientCommand::GoOn(go), cx);
    }
    pub(super) fn lead(&mut self, leader: String, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let waiting = data.detail.as_ref().and_then(|d| Some(d.waiting.as_ref()?.id.clone()));
        let lead = Lead { group_chat: data.group_chat.clone(), operation: BoxClient::new_id(), leader, waiting };
        self.write(ClientCommand::Lead(lead), cx);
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
            _ => command,
        };
        match &command {
            ClientCommand::Send(_) => {
                self.sending = Some(command.clone());
                self.list.jump_to_latest();
            }
            ClientCommand::Stop(_) => self.stopping = Some(command.clone()),
            ClientCommand::GoOn(_) | ClientCommand::Lead(_) if self.moving.is_none() => self.moving = Some(command.clone()),
            _ => return,
        }
        self.retry = None;
        self.error = None;
        cx.notify();
        let client = self.client.clone();
        // As that box takes them, read off the window's thread.
        let files = self.composer.read(cx).read_files(client.clone(), cx);
        let work = move || {
            let mut asked = command.clone();
            if let ClientCommand::Send(SendMessage { files: Some(asked), .. }) = &mut asked {
                match files() {
                    Ok(files) => *asked = files.into_iter().map(|file| SendFile { uri: file.uri, name: file.name }).collect(),
                    Err(why) => return Err((command, why)),
                }
            }
            client.group_chat_command(&asked).map_err(|e| (command, e.to_string()))
        };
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
        for slot in [&mut self.sending, &mut self.stopping, &mut self.moving, &mut self.retry] {
            let id = match slot.as_ref() {
                Some(ClientCommand::Send(c)) => &c.operation,
                Some(ClientCommand::Stop(c)) => &c.operation,
                Some(ClientCommand::GoOn(c)) => &c.operation,
                Some(ClientCommand::Lead(c)) => &c.operation,
                _ => continue,
            };
            if id == operation {
                return slot.take();
            }
        }
        None
    }
    fn answer(&mut self, answer: Result<ClientReceipt, (ClientCommand, String)>, cx: &mut Context<Self>) {
        match answer {
            Ok(receipt) => self.received(receipt, cx),
            Err((command, e)) => {
                let id = match &command {
                    ClientCommand::Send(c) => &c.operation,
                    ClientCommand::Stop(c) => &c.operation,
                    ClientCommand::GoOn(c) => &c.operation,
                    ClientCommand::Lead(c) => &c.operation,
                    _ => return,
                };
                if self.take(id).is_some() {
                    self.retry = Some(command);
                    self.error = Some(e);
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
            && self.files(cx).unwrap_or_default() == sent.files.unwrap_or_default()
        {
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
                    .on_click(cx.listener(move |v, _, _, cx| v.open_member(&p, cx)))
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
        use kuvo_ui::{menu::OwnTrigger, text_field::{Down, Up}};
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
                .capture_action(cx.listener(|v, _: &Up, _, cx| {
                    v.highlighted = v.highlighted.saturating_sub(1);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .capture_action(cx.listener(|v, _: &Down, _, cx| {
                    v.highlighted = (v.highlighted + 1).min(v.matches(cx).len().saturating_sub(1));
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(self.picker(&d, cx));
            crate::session_menu::title_anchored_popover(card.into_any_element())
        });
        div()
            .relative()
            .flex_none()
            .child(trigger.around(div().debug_selector(|| "group-chat-roster".into()).group("group-chat-members").child(button)))
            .children(popover)
            .into_any_element()
    }

    fn notices(&self, d: &GroupChatDetail, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let data = self.data.read(cx);
        let mut out = vec![];
        if let Some(why) = &data.problem {
            out.push(Projection::retry(&self.data, why, cx));
        }
        if let Some(why) = &self.error {
            let mut notice = Notice::inline("group-chat-command-error", Tone::Warning, why.clone()).callout();
            if let Some(command) = self.retry.clone().filter(|command| match command {
                ClientCommand::Stop(_) => data.ready && d.actions.stop,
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
        } else if self.moving.is_some() {
            Some(format!("Waiting for {} to go on.", d.summary.host_name))
        } else if self.answering.lock().unwrap().iter().any(|given| !given.confirmed) {
            Some(format!("Waiting for {} to confirm your answer.", d.summary.host_name))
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

impl Chat {
    /// What it asks you, over the message box: whoever asks, with their face.
    fn asks_over(&self, d: &GroupChatDetail, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some((asking, card)) = self.asking.as_ref().and_then(|asking| Some((asking, asking.card.as_ref()?))).filter(|(_, card)| card.read(cx).is_asking()) {
            let person = &asking.person;
            let face = bot_look(person).map(|look| -> Rc<dyn Fn(Pixels) -> AnyElement> {
                let bot = member_id(person).to_owned();
                Rc::new(move |size| bot_face(&bot, Some(look.clone()), size))
            });
            card.update(cx, |card, _| card.set_asker(Some(Asker { name: Some(person.name.clone().into()), face })));
            return crate::ask_card::over(card, cx);
        }
        let bot = self.asks.read(cx).shown()?.shown().from?.bot?;
        let whose = |member| person(d, member).cloned();
        let mut people: HashMap<String, Person> = d.members.iter().map(|m| (member_id(&m.person).to_owned(), m.person.clone())).collect();
        people.extend(d.results.iter().flat_map(|r| &r.tasks).filter_map(|task| Some((task.id.clone(), whose(&task.member)?))));
        let asker = super::bot(d, &bot);
        let (name, look) = (asker.map(|p| p.name.clone().into()), asker.and_then(bot_look));
        self.asks.update(cx, |card, _| {
            card.set_faces(move |who, size, cx| people.get(who).map(|p| face(p, size, cx)));
            card.set_asker(Some(Asker { name, face: Some(Rc::new(move |size| bot_face(&bot, look.clone(), size))) }));
        });
        crate::ask_card::over(&self.asks, cx)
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

/// `chat` as it was last drawn while nothing in it changed, with its line over it, which moves by
/// itself.
pub(super) fn kept(chat: &Entity<Chat>, cx: &App) -> AnyElement {
    let this = chat.read(cx);
    // (Its computer stops answering without a word.)
    let changed = this.heard != this.data.read(cx).fresh();
    let view = gpui::AnyView::from(chat.clone());
    let view = if changed { view.into_any_element() } else { view.cached(gpui::StyleRefinement::default().size_full()).into_any_element() };
    this.stage.over(view).into_any_element()
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.stage.clear();
        self.heard = self.data.read(cx).fresh();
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
                Some(why) => Projection::retry(&self.data, why, cx),
                None => LoadingLabel::new("group-chat-loading", "Loading group chat…").fill().into_any_element(),
            };
        };
        let main = col().size_full().debug_selector(|| "group-chat-page".into()).on_key_down(cx.listener(|v, event: &gpui::KeyDownEvent, window, cx| {
            dock::tab(&v.composer, &v.cards(), event, window, cx);
        }));
        // (A computer that stopped answering says nothing by itself.)
        if self.data.read(cx).says_status(&d) != self.says_status() {
            self.sync_rows(cx);
        }
        self.read_items(&d, cx);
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
                .child(self.data.read(cx).status(&d, &self.stage, self.list.bottom_inset(), cx))
                .into_any_element()
        } else {
            self.transcript(window, cx)
        };
        self.beside.keep(&self.cards(), &self.composer, window, cx);
        let mut over = self.notices(&d, cx);
        over.extend(self.asks_over(&d, cx));
        let row = self.composer.update(cx, |c, cx| c.row(Vec::new(), window, cx));
        let footer = dock::with_row(self.composer.clone(), row);
        let dock = dock::dock("group-chat-dock", &self.list, over, footer, cx);
        main.child(div().relative().flex_1().min_h_0().child(self.list.docked(body, dock)))
            .children(self.selection_card(cx))
            .children(self.quoting.reply_box(&self.selection, &self.composer, cx))
            .into_any_element()
    }
}
