//! What a bot has under way, what wakes it and where its work comes from.
use super::overview::Reach;
use super::*;
use crate::older::Older;
use kuvo_box::background::PAGES;
use kuvo_box::bots::{BotPage, PageRow, PageSection, WorkSession, WorkState};
use kuvo_box::wakes::Cancel;
use kuvo_box::display_words::{self, counted};

/// All of a bot's sessions, once they're asked for: read a page at a time.
#[derive(Default)]
pub(super) struct AllSessions {
    open: bool,
    /// Its computer has them a page at a time.
    paged: bool,
    /// The first page of those that ended, and the ones after it.
    latest: Vec<WorkSession>,
    older: Older<WorkSession>,
}

/// What stands under the sessions listed, for those that aren't.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Rest {
    /// How many there are, to press.
    Folded(String),
    Reading(Option<usize>),
    More(Option<usize>),
    Failed,
    /// They can't be read now: where they are.
    Away(String),
}

impl BotsView {
    pub(super) fn work_items(&self) -> Vec<Item> {
        let Some(page) = self.snapshot() else { return vec![self.unread(overview::Tab::Work)] };
        let empty = |id: &str| page.sections.iter().any(|section| section.id == id && section.empty.is_some());
        let nothing = empty("sessions") && empty("schedule");
        let mut items = Vec::new();
        if nothing {
            items.push(Item::NoWork { name: page.bot.name.clone() });
        }
        for section in &page.sections {
            let its_own = matches!(section.id.as_str(), "sessions" | "schedule");
            if nothing && its_own {
                continue;
            }
            items.push(Item::Heading(section.id.clone(), section.title.clone(), self.section_line(&section.id)));
            if let Some(words) = section.failed.clone() {
                items.push(Item::Failed { key: format!("{}-failed", section.id), words });
                continue;
            }
            if let Some(words) = section.empty.clone() {
                let words = self.last_known().map_or(words, |computer| format!("There were none when {computer} was last online."));
                items.push(Item::Note { key: format!("{}-none", section.id), words, busy: false });
            }
            items.extend(section.rows.iter().cloned().map(Item::WorkRow));
            if section.id == "sessions" {
                let (others, rest) = self.other_sessions(section);
                let shown = section.rows.len() + others.len();
                items.extend(others.into_iter().map(Item::WorkRow));
                items.extend(rest.map(|rest| Item::MoreSessions { shown, rest }));
            }
        }
        items
    }

    fn work_rows(&self) -> impl Iterator<Item = &PageRow> {
        self.items.iter().filter_map(|item| if let Item::WorkRow(row) = item { Some(row) } else { None })
    }

    /// The lines a page says of itself: where there's nothing to list, or something wasn't read.
    pub fn lines_said(&self) -> Vec<String> {
        self.items.iter().filter_map(|item| if let Item::Note { words, .. } | Item::Failed { words, .. } = item { Some(words.clone()) } else { None }).collect()
    }

    /// The sessions listed on the Work tab, in order.
    pub fn listed_sessions(&self) -> Vec<String> {
        self.work_rows().filter(|row| row.action.as_deref() == Some("session")).map(|row| row.id.clone()).collect()
    }

    /// What a row of the Work tab says: under its title, and at its end.
    pub fn work_said(&self, id: &str) -> Option<(String, String)> {
        self.work_rows().find(|row| row.id == id).map(|row| (row.detail.clone(), row.meta.clone()))
    }

    /// The sessions listed after the page's own, and what's said of those that aren't.
    fn other_sessions(&self, section: &PageSection) -> (Vec<PageRow>, Option<Rest>) {
        let Some(label) = &section.more else { return Default::default() };
        let all = &self.overview.sessions;
        let away = || self.unreached().then(|| Rest::Away(self.others_are_there(section)));
        if !all.open {
            let rest = if section.rest.is_empty() { away() } else { None };
            return (Vec::new(), Some(rest.unwrap_or_else(|| Rest::Folded(label.clone()))));
        }
        if !all.paged {
            return (section.rest.clone(), None);
        }
        let others = all.older.after(&all.latest).filter(|session| section.rows.iter().all(|row| row.id != session.session)).map(|session| self.session_row(session)).collect();
        let rest = if !all.older.is_more(usize::MAX, 0) {
            None
        } else if let Some(away) = away() {
            Some(away)
        } else if all.older.reading {
            Some(Rest::Reading(section.all))
        } else if all.older.failed {
            Some(Rest::Failed)
        } else {
            Some(Rest::More(section.all))
        };
        (others, rest)
    }

    fn others_are_there(&self, section: &PageSection) -> String {
        let computer = self.owner().map(|owner| computer_name(&owner.computer).to_owned()).unwrap_or_default();
        let listed = section.rows.len() + self.overview.sessions.older.after(&self.overview.sessions.latest).filter(|session| section.rows.iter().all(|row| row.id != session.session)).count();
        match section.all.and_then(|all| all.checked_sub(listed)) {
            Some(1) => format!("One more is on {computer}. It shows when that’s back."),
            Some(count) if count > 1 => format!("{} more are on {computer}. They show when that’s back.", counted(count)),
            _ => format!("Others are on {computer}. They show when that’s back."),
        }
    }

    /// A session read on its own, as the page's rows say theirs.
    fn session_row(&self, session: &WorkSession) -> PageRow {
        let project = session.project.as_deref().map(|project| self.project_name(project)).unwrap_or_default();
        let kind = match session.state {
            WorkState::Finished => "finished",
            WorkState::Failed => "failed",
            WorkState::Stopped => "stopped",
            _ => "",
        };
        let state = state_words(session.state).unwrap_or_default();
        PageRow {
            id: session.session.clone(),
            kind: kind.into(),
            title: display_words::session_title(session.title.as_deref()).to_owned(),
            detail: [state, &project].into_iter().filter(|words| !words.is_empty()).collect::<Vec<_>>().join(" · "),
            meta: session.started.and_then(|started| display_words::age(started, self.now())).map(|age| age.words).unwrap_or_default(),
            old: None,
            label: None,
            action: Some("session".into()),
            allow: None,
        }
    }

    /// Lists the sessions the page leaves out, or the next of them.
    pub fn show_sessions(&mut self, cx: &mut Context<Self>) {
        let client = self.owner_client();
        let all = &mut self.overview.sessions;
        if !all.open {
            all.open = true;
            all.paged = client.advertises(PAGES);
        }
        if all.paged && !all.older.reading {
            let first = all.latest.is_empty();
            let (read, before) = all.older.begin(&all.latest);
            self.read_sessions("read-sessions", before, cx, move |this, page| {
                let all = &mut this.overview.sessions;
                if !all.older.is_latest(read) {
                    return;
                }
                match page {
                    Some((sessions, more)) if first => {
                        all.latest = sessions;
                        all.older.take(read, Some((Vec::new(), more)));
                    }
                    page => all.older.take(read, page),
                }
            });
        }
        self.rebuild(cx);
    }

    /// Its sessions changed: those listed after the page's own are from before, so they're read again.
    pub(super) fn sessions_changed(&mut self, page: &BotPage, cx: &mut Context<Self>) {
        fn sessions(page: &BotPage) -> Option<&PageSection> {
            page.sections.iter().find(|section| section.id == "sessions")
        }
        let all = &self.overview.sessions;
        if !all.open || !all.paged || all.latest.is_empty() || all.older.reading || self.snapshot().and_then(sessions) == sessions(page) {
            return;
        }
        self.read_sessions("read-latest-sessions", None, cx, |this, page| {
            let all = &mut this.overview.sessions;
            // (One failed keeps what's listed; one being read now goes on from what it began after.)
            if let Some((now, more)) = page.filter(|_| !all.older.reading) {
                all.older.heard(&all.latest, &now);
                if !more {
                    all.older.start_over();
                    let (read, _) = all.older.begin(&now);
                    all.older.take(read, Some((Vec::new(), false)));
                }
                all.latest = now;
            }
        });
    }

    fn read_sessions(&mut self, name: &str, before: Option<kuvo_box::background::Before>, cx: &mut Context<Self>, take: impl FnOnce(&mut BotsView, Option<(Vec<WorkSession>, bool)>) + 'static) {
        let Some(bot) = self.bot() else { return };
        let (session, shown) = (bot.session.clone(), self.shown.clone());
        self.run_on(
            self.owner_client(),
            name,
            move |client| client.finished_sessions(&session, before.as_ref(), None),
            move |this, page, _| {
                if this.shown == shown {
                    take(this, page.ok().map(|page| (page.finished, page.more)));
                }
            },
            cx,
        );
    }

    // MARK: Changing it

    /// Opens what a row names.
    pub(super) fn open_work(&mut self, row: &PageRow, cx: &mut Context<Self>) {
        match row.action.as_deref() {
            Some("session") => self.act(Act::OpenSession(row.id.clone()), cx),
            Some("queue") => {
                if let Some(bot) = self.bot() {
                    cx.emit(BotsEvent::Items { bot: bot.id.clone(), name: bot.name.clone() });
                }
            }
            _ => {}
        }
    }

    /// What stopping a wake-up or a watch asks its computer, where it can be stopped now.
    pub(super) fn stops(&self, row: &PageRow) -> Option<Cancel> {
        let token = row.action.clone().filter(|_| !self.read_only() && !self.unreached())?;
        match row.kind.as_str() {
            "wake" => Some(Cancel::Wake(token)),
            "watch" => Some(Cancel::Watch(token)),
            _ => None,
        }
    }

    pub(super) fn ask_to_stop(&mut self, cancel: Option<Cancel>, cx: &mut Context<Self>) {
        (self.overview.confirm, self.overview.allowing) = (cancel, None);
        cx.notify();
    }

    /// Asks whether the watch `letters` may run its check; none: not now.
    pub fn ask_to_allow(&mut self, letters: Option<String>, cx: &mut Context<Self>) {
        (self.overview.confirm, self.overview.allowing) = (None, letters);
        cx.notify();
    }

    /// Lets it run `check`, as its question showed it.
    pub(super) fn allow_watch(&mut self, letters: String, check: String, cx: &mut Context<Self>) {
        let Some(session) = self.bot().map(|bot| bot.session.clone()) else { return };
        self.change_work("stop", move |client, _| client.allow_watch(&session, &letters, &check), cx);
    }

    pub(super) fn stop_waking(&mut self, cancel: Cancel, cx: &mut Context<Self>) {
        let Some(session) = self.bot().map(|bot| bot.session.clone()) else { return };
        self.change_work("stop", move |client, _| client.cancel_wake(&session, &cancel), cx);
    }

    /// Its question answered: what it asks about is stopped.
    #[cfg(feature = "shots")]
    pub fn stop_asked(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.overview.confirm.clone() {
            self.stop_waking(cancel, cx);
        }
    }

    fn change_work(&mut self, what: &str, change: impl FnOnce(&BoxClient, &str) -> kuvo_box::Result<()> + Send + 'static, cx: &mut Context<Self>) {
        if self.read_only() || self.reach() == Reach::Waking {
            return;
        }
        let Some(id) = self.bot().map(|bot| bot.id.clone()).filter(|id| !self.change_pending(id)) else { return };
        let (key, shown, bot) = (format!("{id}/{what}"), self.shown.clone(), id.clone());
        self.set_busy(&key, "Saving…");
        self.problem = None;
        self.run_there(
            &id,
            self.owner_client(),
            key.clone(),
            move |client| change(client, &bot),
            Err,
            move |this, result, cx| {
                this.done(&key);
                if this.shown == shown {
                    // (One that couldn't be stopped is still asked about.)
                    if result.is_ok() {
                        (this.overview.confirm, this.overview.allowing) = (None, None);
                    }
                    this.problem = result.err().map(|error| edit_problem(&error, "Couldn’t save this change.", "Try again."));
                    this.read_overview(cx);
                }
            },
            cx,
        );
        self.rebuild(cx);
    }
}
