//! One subscription per visible transcript or card. A line without a page
//! updates the header and receipts without replacing any public messages.
use super::*;

/// How long until a chat its computer couldn't give is asked for again, after `tries` in a row: each
/// may go over the relay, for something that may never go away.
fn again(tries: u32) -> std::time::Duration {
    std::time::Duration::from_secs((5 << tries.min(4)).min(60))
}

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
    /// Its messages from the one after `start` to `through`. (Zero: from its first one.)
    start: u64,
    through: u64,
    task: Option<Task<()>>,
    /// Waits to be asked for again.
    pub waits: bool,
    /// Whether its computer is connected, once that's known.
    connected: Option<bool>,
    /// The page before those, on its way, or why it couldn't be read.
    earlier: Option<Task<()>>,
    pub earlier_failed: Option<String>,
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
            start: 0,
            through: 0,
            task: None,
            waits: false,
            connected: None,
            earlier: None,
            earlier_failed: None,
        }
    }
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        self.waits = false;
        self.ready = false;
        cx.notify();
    }
    /// Whether its computer is connected now. As it comes back, a chat that waits is asked for at once.
    pub fn computer_is(&mut self, connected: bool, cx: &mut Context<Self>) {
        let was = self.connected.replace(connected);
        if self.waits && connected && was == Some(false) {
            self.read(cx);
        }
    }
    pub fn read(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        self.ready = false;
        self.waits = false;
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
            let mut tries = 0;
            loop {
                let feed = client.follow_group_chat(&group_chat, after);
                let mut sequence = None;
                loop {
                    let mut detail = match feed.next().await {
                        Ok(Some(d)) if sequence.is_none_or(|n: u64| n.checked_add(1) == d.sequence.as_u64()) => d,
                        Err(e) => {
                            let away = matches!(&e, kuvo_box::Error::Refused(refusal) if refusal.status == 503);
                            let failed = this.update(cx, |v, cx| {
                                v.waits = away;
                                v.refused(&e, cx);
                            });
                            if failed.is_err() || !away {
                                return;
                            }
                            // (Followed on, its box would go on asking at its own pace.)
                            drop(feed);
                            // (It may be able to by then: it opens without being asked to.)
                            cx.background_executor().timer(again(tries)).await;
                            tries += 1;
                            if this.update(cx, |v, _| v.waits = false).is_err() {
                                return;
                            }
                            break;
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
                    (sequence, tries) = (detail.sequence.as_u64(), 0);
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
    /// Whether there are messages before those read.
    pub fn has_earlier(&self) -> bool {
        self.start > 0
    }
    /// Reads the page before those read, unless it's on its way or couldn't be.
    pub fn read_earlier(&mut self, cx: &mut Context<Self>) {
        if self.start == 0 || self.earlier.is_some() || self.earlier_failed.is_some() {
            return;
        }
        let (client, group_chat, start) = (self.client.clone(), self.group_chat.clone(), self.start);
        let page = cx.background_executor().spawn(async move { client.group_chat_before(&group_chat, start + 1) });
        self.earlier = Some(cx.spawn(async move |this, cx| {
            let page = page.await;
            this.update(cx, |v, cx| {
                v.earlier = None;
                // (It began at its last page again meanwhile: what's before that is asked for as it's scrolled to.)
                if v.start == start {
                    v.earlier_failed = page.map_err(|error| error.to_string()).and_then(|detail| v.take_earlier(detail)).err();
                }
                cx.notify();
            })
            .ok();
        }));
    }
    pub fn try_earlier_again(&mut self, cx: &mut Context<Self>) {
        self.earlier_failed = None;
        self.read_earlier(cx);
        cx.notify();
    }
    fn take_earlier(&mut self, detail: GroupChatDetail) -> Result<(), String> {
        let page = detail.page.filter(|page| page.through.as_u64() == Some(self.start)).ok_or("Couldn’t confirm the earlier messages.")?;
        let after = page.after.as_u64().filter(|after| *after < self.start).ok_or("Couldn’t confirm the earlier messages.")?;
        if !page.messages.iter().map(|m| m.sequence.as_u64()).eq((after + 1..=self.start).map(Some)) {
            return Err("Couldn’t confirm the earlier messages.".into());
        }
        self.messages.splice(..0, page.messages);
        self.start = after;
        Ok(())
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
            if end < start || (page.more && start == end) {
                return Err(invalid());
            }
            // More than a page came since: it goes on from the last one, and what's before is read
            // as it's scrolled to.
            if start > self.through {
                self.messages.clear();
                (self.start, self.through) = (start, start);
                (self.earlier, self.earlier_failed) = (None, None);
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
        self.waits = false;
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
    pub(super) fn said(&self, d: &GroupChatDetail) -> Option<(LineWords, Look)> {
        let activity = self.line.clone().filter(|activity| activity.line.is_some() && d.wait.is_none())?;
        Some(crate::entries::said_line(activity)).filter(|(_, look)| *look != Look::Start)
    }

    /// Who writes in it now, as its line says.
    pub(super) fn writes(&self, d: &GroupChatDetail) -> bool {
        self.said(d).is_some_and(|(words, _)| words.words.as_ref() == "Writing")
    }

    /// Everyone at work on a part of it now, as far as their computers are heard; the one speaking first.
    pub(super) fn at_work<'a>(&self, d: &'a GroupChatDetail) -> Vec<&'a Person> {
        let speaks = d.speaker.as_ref().filter(|_| self.said(d).is_some_and(|(_, look)| look.lit()));
        let parts = d.results.iter().flat_map(|result| &result.tasks).filter(|task| task.status == TaskStatus::Started).map(|task| &task.member);
        let mut at_work: Vec<&Person> = Vec::new();
        for person in speaks.into_iter().chain(parts).filter_map(|member| person(d, member)) {
            if person.computer.freshness == Freshness::Fresh && at_work.iter().all(|other| other.member != person.member) {
                at_work.push(person);
            }
        }
        at_work
    }

    /// Whoever works for the chat, while its line says it needs your answer.
    pub(super) fn stands_still<'a>(&self, d: &'a GroupChatDetail) -> Option<&'a Person> {
        self.said(d).filter(|(_, look)| look.asks())?;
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

    pub fn status(&self, d: &GroupChatDetail, stage: &LineStage, under: Pixels, cx: &App) -> AnyElement {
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
            // The speaker's own face or mark. Between turns the same space stays empty.
            let waiting = self.waits(d);
            let speaker = waiting.map(|w| &w.member).or(d.speaker.as_ref()).and_then(|speaker| person(d, speaker));
            let at_work = self.at_work(d);
            let several = at_work.len() > 1 && waiting.is_none() && self.said(d).is_none_or(|(_, look)| look.lit());
            let line = if let Some(waiting) = waiting {
                let (who, why) = waiting_words(d, waiting);
                WorkingLine::new("working-row", worker(speaker), Look::Shut, LineWords::new(who)).why(Some(why.into()))
            } else if several {
                WorkingLine::several("working-row", at_work.iter().map(|person| worker(Some(person))).collect(), Look::Work, LineWords::of(names(&at_work), "are working"))
            } else if let Some((speaker, (words, look))) = speaker.zip(self.said(d)) {
                WorkingLine::new("working-row", worker(Some(speaker)), look, LineWords::of(speaker.name.clone(), does(&words.words, look)))
            } else {
                let look = if speaker.is_some() && d.wait.is_none() { Look::Work } else { Look::Start };
                WorkingLine::new("working-row", worker(speaker), look, LineWords::new(text))
            };
            // (A line for each who speaks: another's steps are no news of this one's.)
            let whose = speaker.map_or_else(String::new, |speaker| format!("{:?}", speaker.member));
            return row.child(div().id(SharedString::from(whose)).child(line.lead(FACE).on(Some(stage.clone()), under))).into_any_element();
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

/// "Ren and Wren", "Ren, Wren and Neon", "Ren, Wren and 2 more".
fn names(people: &[&Person]) -> String {
    let name = |at: usize| people[at].name.as_str();
    match people.len() {
        0 => String::new(),
        1 => name(0).to_owned(),
        2 => format!("{} and {}", name(0), name(1)),
        3 => format!("{}, {} and {}", name(0), name(1), name(2)),
        more => format!("{}, {} and {} more", name(0), name(1), more - 2),
    }
}

/// What a line says ("Reading files"), said of someone: "is reading files".
fn does(words: &str, look: Look) -> String {
    if let Some(quiet) = words.strip_prefix("No word ") {
        return format!("has been quiet {quiet}");
    }
    let mut letters = words.chars();
    let words = letters.next().map(|first| first.to_lowercase().chain(letters).collect::<String>()).unwrap_or_default();
    let doing = words.split(' ').next().is_some_and(|word| word.ends_with("ing"));
    match () {
        () if look.asks() => words,
        () if doing => format!("is {words}"),
        // (Words this doesn't know the form of.)
        () => "is working".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_line_says_is_said_of_someone() {
        for (words, look, said) in [
            ("Reading files", Look::Read, "is reading files"),
            ("Thinking", Look::Think, "is thinking"),
            ("Trying again", Look::Again, "is trying again"),
            ("Needs your answer", Look::You, "needs your answer"),
            ("Needs your OK", Look::Ok, "needs your OK"),
            ("No word for 2 min", Look::Shut, "has been quiet for 2 min"),
            ("Newer words", Look::Work, "is working"),
        ] {
            assert_eq!(does(words, look), said);
        }
    }
}
