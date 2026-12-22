use super::*;

#[derive(Default)]
pub(super) struct Form {
    choices: Option<Reading<Candidates>>,
    leader: Option<Member>,
    members: Vec<Member>,
    adding: bool,
    submission: Option<Create>,
    busy: bool,
    error: Option<String>,
    read: Option<Task<()>>,
}

impl Form {
    pub fn disconnected(&mut self) {
        self.read = None;
        self.choices = Some(Reading::Failed("Reconnecting…".into()));
    }
    pub fn needs_refresh(&self) -> bool {
        matches!(self.choices, None | Some(Reading::Failed(_))) && self.read.is_none()
    }
}

impl GroupChats {
    pub(super) fn candidates(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.form.choices = None;
        if self.live {
            self.form.read = Some(cx.spawn(async move |this, cx| {
                let answer = cx.background_executor().spawn(async move { client.group_chat_candidates() }).await;
                this.update(cx, |v, cx| v.offered(answer, cx)).ok();
            }));
        } else {
            self.offered(client.group_chat_candidates(), cx);
        }
        cx.notify();
    }
    fn offered(&mut self, answer: kuvo_box::Result<Candidates>, cx: &mut Context<Self>) {
        self.form.read = None;
        self.form.choices = Some(match answer {
            Ok(data) => {
                if self.form.leader.is_none() {
                    self.form.leader = data
                        .candidates
                        .iter()
                        .find(|c| c.can_lead && c.person.computer.freshness == Freshness::Fresh)
                        .map(|c| c.person.member.clone());
                }
                Reading::Ready(data)
            }
            Err(e) => Reading::Failed(e.to_string()),
        });
        cx.notify();
    }
    fn confirmed(&self) -> Option<&Person> {
        if self.live && self.client.line().silent_for(kuvo_box::Timing::default().silent_after) {
            return None;
        }
        let Some(Reading::Ready(data)) = &self.form.choices else { return None };
        if !self.form.members.iter().all(|id| {
            data.candidates
                .iter()
                .any(|c| c.can_join && c.person.member == *id && c.person.computer.freshness == Freshness::Fresh)
        }) {
            return None;
        }
        data.candidates
            .iter()
            .find(|c| c.can_lead && Some(&c.person.member) == self.form.leader.as_ref() && c.person.computer.freshness == Freshness::Fresh)
            .map(|c| &c.person)
    }
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.form.busy {
            return;
        }
        let Some(leader) = self.confirmed() else { return };
        let Member::Bot(bot) = &leader.member else { return };
        let request = self.form.submission.clone().unwrap_or_else(|| Create {
            operation: BoxClient::new_id(),
            leader: bot.bot.clone(),
            host: leader.computer.key.clone(),
            members: (!self.form.members.is_empty()).then(|| self.form.members.clone()),
        });
        self.form.submission = Some(request.clone());
        self.form.busy = true;
        self.form.error = None;
        let client = self.client.clone();
        let send = move || client.group_chat_command(&ClientCommand::Create(request));
        if self.live {
            cx.spawn(async move |this, cx| {
                let answer = cx.background_executor().spawn(async move { send() }).await;
                this.update(cx, |v, cx| v.created(answer, cx)).ok();
            })
            .detach();
        } else {
            self.created(send(), cx);
        }
        cx.notify();
    }
    fn created(&mut self, answer: kuvo_box::Result<ClientReceipt>, cx: &mut Context<Self>) {
        self.form.busy = false;
        match answer {
            Ok(receipt) if receipt.status == DeliveryStatus::Accepted && receipt.group_chat.is_some() => {
                self.form = Form::default();
                if !self.live {
                    self.listed(self.client.group_chats(), cx);
                }
                if self.selected.as_deref() == Some(NEW) {
                    cx.emit(Event::Pick(key(receipt.group_chat.as_ref().unwrap())));
                }
            }
            Ok(receipt) => {
                if receipt.status == DeliveryStatus::Failed {
                    self.form.submission = None;
                }
                self.form.error = Some(receipt.words.unwrap_or_else(|| "Couldn’t confirm the new group chat. Try again.".into()));
            }
            Err(e) => self.form.error = Some(e.to_string()),
        }
        cx.notify();
    }

    fn options(&self, data: &Candidates, lead: bool, cx: &mut Context<Self>) -> AnyElement {
        let choices: Vec<_> = data
            .candidates
            .iter()
            .filter(|c| {
                if lead {
                    matches!(c.person.member, Member::Bot(_))
                } else {
                    Some(&c.person.member) != self.form.leader.as_ref()
                }
            })
            .collect();
        if choices.is_empty() {
            if data.computers.iter().any(|c| c.freshness != Freshness::Fresh) {
                return div().into_any_element();
            }
            return Empty::new(
                "group-chat-none",
                if lead {
                    "No bots available to lead a group chat."
                } else {
                    "No other members available."
                },
            )
            .dense()
            .into_any_element();
        }
        option_list(cx)
            .children(choices.iter().enumerate().map(|(i, c)| {
                let p = &c.person;
                let member = p.member.clone();
                let id = format!("group-chat-{}-{i}", if lead { "leader" } else { "member" });
                let selected = if lead {
                    self.form.leader.as_ref() == Some(&member)
                } else {
                    self.form.members.contains(&member)
                };
                let desc = if lead && let Some(job) = p.job.as_ref().filter(|j| !j.is_empty()) {
                    format!("{job} on {}", p.computer.name)
                } else {
                    role(p)
                };
                let enabled = if lead { c.can_lead } else { c.can_join };
                let mut row = OptionCard::row(id.clone(), p.name.clone(), i + 1 == choices.len())
                    .first(i == 0)
                    .selector(id)
                    .leading(face(p, if lead { S8 } else { S6 }, cx))
                    .description(c.reason.clone().unwrap_or(desc))
                    .selected(selected)
                    .compact()
                    .disabled(self.form.busy || (!enabled || p.computer.freshness != Freshness::Fresh) && (lead || !selected));
                if !lead {
                    row = row.mark(OptionMark::Check);
                }
                row.on_click(cx.listener(move |this, _, _, cx| {
                    let f = &mut this.form;
                    f.submission = None;
                    f.error = None;
                    f.members.retain(|m| m != &member);
                    if lead {
                        f.leader = Some(member.clone());
                    } else if !selected {
                        f.members.push(member.clone());
                    }
                    cx.notify();
                }))
            }))
            .into_any_element()
    }

    pub(super) fn create_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let busy = self.form.busy;
        let body = match &self.form.choices {
            Some(Reading::Failed(why)) => CouldntLoad::new("group-chat-choices-error", "Couldn’t read the bots.")
                .then(why.clone())
                .on_retry(cx.listener(|v, _, _, cx| v.candidates(cx)))
                .into_any_element(),
            Some(Reading::Ready(data)) => {
                let name = self.confirmed().map_or("The leader", |p| p.name.as_str());
                col()
                    .gap(S5)
                    .children(data.computers.iter().filter_map(computer_notice).enumerate().map(|(i, text)| {
                        Notice::inline(format!("computer-{i}"), Tone::Warning, text).action("Retry", cx.listener(|v, _, _, cx| v.candidates(cx)))
                    }))
                    .child(col().child(ListHeader::new("group-chat-pick", "Leader")).child(self.options(data, true, cx)))
                    .child(
                        col()
                            .gap(S2)
                            .child(
                                ListHeader::new("group-chat-members", "Members").meta("Optional").end_slot(
                                    Button::new("group-chat-add", "Add Members")
                                        .icon(I::Plus)
                                        .size(ButtonSize::Small)
                                        .selected(self.form.adding)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.form.adding = !v.form.adding;
                                            cx.notify();
                                        })),
                                ),
                            )
                            .when(self.form.adding || !self.form.members.is_empty(), |d| {
                                d.child(self.options(data, false, cx))
                                    .child(note("Members can read all messages in this group chat, including earlier ones.", cx))
                            })
                            .child(prose(format!("{name} can invite bots and sessions or start new sessions as needed.")).text_color(c.text_muted)),
                    )
                    .into_any_element()
            }
            _ => LoadingLabel::new("group-chat-choices", "Loading bots and sessions…").into_any_element(),
        };
        div()
            .id("group-chat-form")
            .size_full()
            .bg(c.sidebar)
            .overflow_y_scroll()
            .child(
                col().w_full().items_center().p(S8).child(
                    col()
                        .w_full()
                        .max_w(px(630.))
                        .gap(S5)
                        .child(
                            col()
                                .gap(S2)
                                .child(div().text_ui(T::Title).medium().child("Create Group Chat"))
                                .child(prose("Choose a bot to lead. Your first message starts the discussion.").text_color(c.text_muted)),
                        )
                        .child(body)
                        .when_some(self.form.error.clone(), |d, text| {
                            d.child(Notice::inline("create-error", Tone::Warning, text))
                        })
                        .child(
                            line()
                                .flex_wrap()
                                .justify_end()
                                .child(Button::new("group-chat-cancel", "Cancel").disabled(busy).on_click(cx.listener(|v, _, _, cx| {
                                    v.form = Form::default();
                                    cx.emit(Event::Back);
                                })))
                                .child(
                                    div().debug_selector(|| "group-chat-create".into()).child(
                                        Button::new(
                                            "group-chat-save",
                                            if self.form.submission.is_some() && !busy {
                                                "Retry"
                                            } else {
                                                "Create Group Chat"
                                            },
                                        )
                                        .primary()
                                        .loading(busy)
                                        .disabled(busy || self.confirmed().is_none())
                                        .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
                                    ),
                                ),
                        ),
                ),
            )
            .into_any_element()
    }
}
