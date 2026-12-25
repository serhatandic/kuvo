//! One subscription per visible transcript or card. A line without a page
//! updates the header and receipts without replacing any public messages.
use super::*;

pub(super) struct Projection {
    pub group_chat: Reference,
    pub detail: Option<GroupChatDetail>,
    /// What its speaker does, as it came with `detail`: its time counts from then.
    line: Option<kuvo_box::messages::Activity>,
    pub messages: Vec<Message>,
    pub problem: Option<String>,
    /// Its computer said it isn't there any more.
    pub gone: bool,
    pub ready: bool,
    client: BoxClient,
    live: bool,
    transcript: bool,
    through: u64,
    task: Option<Task<()>>,
}

impl Projection {
    pub fn new(client: BoxClient, group_chat: Reference, live: bool, transcript: bool) -> Self {
        Self {
            client,
            group_chat,
            live,
            transcript,
            detail: None,
            line: None,
            messages: vec![],
            problem: None,
            gone: false,
            ready: false,
            through: 0,
            task: None,
        }
    }
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        self.ready = false;
        cx.notify();
    }
    pub fn read(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        self.ready = false;
        cx.notify();
        let (client, group_chat, mut after) = (self.client.clone(), self.group_chat.clone(), self.through);
        if !self.live {
            loop {
                match client.group_chat_detail(&group_chat, after) {
                    Ok(d) => match self.take(d, cx) {
                        Ok(Some(next)) => after = next,
                        Ok(None) => return,
                        Err(why) => {
                            self.fail(why, cx);
                            return;
                        }
                    },
                    Err(e) => {
                        self.refused(&e, cx);
                        return;
                    }
                }
            }
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            loop {
                let feed = client.follow_group_chat(&group_chat, after);
                let mut sequence = None;
                loop {
                    let mut detail = match feed.next().await {
                        Ok(Some(d)) if sequence.is_none_or(|n: u64| n.checked_add(1) == d.sequence.as_u64()) => d,
                        Err(e) => {
                            this.update(cx, |v, cx| v.refused(&e, cx)).ok();
                            return;
                        }
                        _ => {
                            this.update(cx, |v, cx| {
                                v.ready = false;
                                cx.notify();
                            })
                            .ok();
                            break;
                        }
                    };
                    sequence = detail.sequence.as_u64();
                    let mut paged = false;
                    loop {
                        match this.update(cx, |v, cx| (v.take(detail, cx), v.through)) {
                            Err(_) => return,
                            Ok((Err(why), _)) => {
                                this.update(cx, |v, cx| v.fail(why, cx)).ok();
                                return;
                            }
                            Ok((Ok(None), cursor)) => {
                                after = cursor;
                                break;
                            }
                            Ok((Ok(Some(cursor)), _)) => (after, paged) = (cursor, true),
                        }
                        let (reader, target) = (client.clone(), group_chat.clone());
                        detail = match cx.background_executor().spawn(async move { reader.group_chat_detail(&target, after) }).await {
                            Ok(d) => d,
                            Err(e) => {
                                this.update(cx, |v, cx| v.refused(&e, cx)).ok();
                                return;
                            }
                        };
                    }
                    // (What it follows starts where this one did: from here on, only what's new.)
                    if paged {
                        break;
                    }
                }
            }
        }));
    }
    fn refused(&mut self, why: &kuvo_box::Error, cx: &mut Context<Self>) {
        self.gone = why.refusal().is_some_and(|refusal| refusal.status == 404 && !refusal.older_box);
        self.fail(why.to_string(), cx);
    }
    fn fail(&mut self, why: String, cx: &mut Context<Self>) {
        self.problem = Some(why);
        self.ready = false;
        cx.notify();
    }
    fn take(&mut self, mut d: GroupChatDetail, cx: &mut Context<Self>) -> Result<Option<u64>, String> {
        let invalid = || "Couldn’t confirm the latest messages.".to_owned();
        if d.summary.group_chat != self.group_chat {
            return Err(invalid());
        }
        let mut more = false;
        if self.transcript
            && let Some(page) = d.page.take()
        {
            let start = page.after.as_u64().ok_or_else(invalid)?;
            let end = page.through.as_u64().ok_or_else(invalid)?;
            if start > self.through || end < start || (page.more && start == end) {
                return Err(invalid());
            }
            for message in page.messages {
                let seq = message.sequence.as_u64().ok_or_else(invalid)?;
                if seq > self.through {
                    if seq != self.through + 1 || seq > end {
                        return Err(invalid());
                    }
                    self.messages.push(message);
                    self.through = seq;
                }
            }
            if end > self.through {
                return Err(invalid());
            }
            more = page.more && end == self.through;
        }
        // An older cached snapshot cannot re-enable the last live actions.
        if self
            .detail
            .as_ref()
            .is_some_and(|old| old.summary.revision.as_u64() > d.summary.revision.as_u64())
        {
            self.ready = false;
        } else {
            self.line = d.line.take().and_then(|line| serde_json::from_value(line).ok());
            self.detail = Some(d);
            self.ready = !more;
        }
        self.problem = None;
        self.gone = false;
        cx.notify();
        Ok(more.then_some(self.through))
    }
    pub fn fresh(&self) -> bool {
        self.ready
            && (!self.live || !self.client.line().silent_for(kuvo_box::Timing::default().silent_after))
            && self.detail.as_ref().is_some_and(|d| d.summary.freshness == Freshness::Fresh)
    }
    pub fn status_words(&self, d: &GroupChatDetail) -> String {
        if !self.fresh() {
            let mut words = d.summary.notice.clone().unwrap_or_else(|| format!("Reconnecting to {}…", d.summary.host_name));
            if self.ready && d.actions.send {
                words.push_str(" New messages will wait for a connection.");
            }
            words
        } else if let Some(wait) = &d.wait {
            format!("{} · {} · {}", d.status, wait.reason, wait.computer.name)
        } else if let Some(waiting) = self.waits(d) {
            let (who, why) = waiting_words(d, waiting);
            format!("{who} {why}")
        } else if d.summary.state == GroupChatState::Resting {
            d.summary.attention.clone().unwrap_or_default()
        } else {
            d.status.clone()
        }
    }

    /// What its speaker does, as its own conversation's line says it, once it's at something.
    pub(super) fn said(&self, d: &GroupChatDetail) -> Option<(LineWords, Look, u32)> {
        let activity = self.line.clone().filter(|activity| activity.line.is_some() && d.wait.is_none())?;
        Some(crate::entries::said_line(activity, None)).filter(|(_, look, _)| *look != Look::Start)
    }

    /// Whoever works for the chat, while its line says it needs your answer.
    pub(super) fn stands_still<'a>(&self, d: &'a GroupChatDetail) -> Option<&'a Person> {
        self.said(d).filter(|(_, look, _)| *look == Look::You)?;
        person(d, d.speaker.as_ref()?)
    }

    /// Who the chat waits for, unless their turn has just begun or says what it does.
    pub(super) fn waits<'a>(&self, d: &'a GroupChatDetail) -> Option<&'a Waiting> {
        d.waiting.as_ref().filter(|waiting| d.wait.is_none() && !waiting.why_words.is_empty() && self.said(d).is_none())
    }

    /// Whether anything is said under the messages: at rest only what went wrong is, and what
    /// can't be reached.
    pub fn says_status(&self, d: &GroupChatDetail) -> bool {
        d.summary.state != GroupChatState::Resting || d.summary.attention.is_some() || !self.fresh()
    }

    pub fn status(&self, d: &GroupChatDetail, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let stale = !self.fresh();
        let idle = d.summary.state == GroupChatState::AwaitingPurpose;
        let attention = d.summary.attention.is_some();
        let text = self.status_words(d);
        let row = div()
            .id("group-chat-status")
            .when(stale, |row| row.debug_selector(|| "group-chat-stale".into()))
            .when(!stale && d.wait.is_some(), |row| row.debug_selector(|| "group-chat-wait".into()))
            .role(gpui::Role::Status)
            .aria_label(text.clone());
        if !stale && !idle && !attention {
            // (Whose turn it is, or who it waits for, by its own face; between turns, a plain one.)
            let waiting = self.waits(d);
            let speaker = waiting.map(|w| &w.member).or(d.speaker.as_ref()).and_then(|speaker| person(d, speaker));
            let line = if let Some(waiting) = waiting {
                let (who, why) = waiting_words(d, waiting);
                WorkingLine::new("working-row", worker(speaker), Look::Shut, LineWords { verb: who.into(), object: why.into(), strong: true, ..LineWords::default() })
            } else if let Some((speaker, (words, look, nods))) = speaker.zip(self.said(d)) {
                WorkingLine::new("working-row", worker(Some(speaker)), look, words).named(Some(speaker.name.clone().into())).nods(nods)
            } else {
                let look = if speaker.is_some() && d.wait.is_none() { Look::Work } else { Look::Start };
                let words = LineWords { running: look == Look::Work, ..LineWords::plain(text) };
                WorkingLine::new("working-row", worker(speaker), look, words)
            };
            // (A line for each who speaks: another's steps are no news of this one's.)
            let whose = speaker.map_or_else(String::new, |speaker| format!("{:?}", speaker.member));
            return row.child(div().id(SharedString::from(whose)).child(line.face(FACE))).into_any_element();
        }
        let tone = if stale || attention { c.warning_text } else { c.text_muted };
        let mark = if stale || idle { I::Clock } else { I::Warning };
        row.child(
            line()
                .text_color(tone)
                .child(lead(Some(Icon::new(mark).size(IconSize::Nav).color(tone).into_any_element())).debug_selector(|| "working-face".into()))
                .child(label(text).debug_selector(|| "working-word".into()).flex_1().min_w_0()),
        )
        .into_any_element()
    }
    pub fn retry(view: &Entity<Self>, why: &str, cx: &App) -> AnyElement {
        let view = view.clone();
        let failed = CouldntLoad::new("group-chat-error", "Couldn’t read the group chat.").dense();
        crate::restart::or_retry(failed, why, move |_, _, cx| view.update(cx, |v, cx| v.read(cx)), cx).into_any_element()
    }
}

/// "Waiting for Neon", and "since 12:58 · it answers after its current task".
fn waiting_words(d: &GroupChatDetail, waiting: &Waiting) -> (String, String) {
    let name = person(d, &waiting.member).map_or("a member", |p| p.name.as_str());
    (format!("Waiting for {name}"), format!("since {} · {}", waiting.since_words, waiting.why_words))
}
