//! The selected owner's page. A cached reading can be shown while disconnected,
//! but it can never grant permission to edit.
use super::*;
use kuvo_box::Error;
use kuvo_box::bots::{BotPage, PageRow};
use kuvo_box::wakes::Cancel;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Tab {
    #[default]
    Work,
    Job,
    Memory,
    Settings,
}

impl Tab {
    pub fn word(self) -> &'static str {
        match self {
            Tab::Work => "work",
            Tab::Job => "job",
            Tab::Memory => "memory",
            Tab::Settings => "settings",
        }
    }
}

#[derive(Default)]
pub(super) struct Overview {
    pub tab: Tab,
    pub cache: HashMap<(String, String), (BotPage, f64)>,
    pub failed: bool,
    pub reading: bool,
    /// Nobody answered: the read is taking too long, or its computer couldn't be reached.
    pub unanswered: bool,
    /// The first read is taking longer than usual.
    pub slow: bool,
    /// Try Again was pressed, and its answer isn't here yet.
    pub retrying: bool,
    /// Its computer sleeps and nothing of the page was ever read here, so it was woken for it.
    pub woken: bool,
    pub expanded: Vec<String>,
    pub confirm: Option<Cancel>,
    /// Each bot's notes, as last read.
    pub notes: HashMap<(String, String), memory::Kept>,
    pub memory: memory::MemoryView,
    pub job: job::JobView,
}

/// How the computer a bot lives on stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Reach {
    There,
    /// A rented one on standby: a change wakes it.
    Asleep,
    Waking,
    Updating,
    Away,
}

/// A change on its way to a computer that's being woken for it.
pub(super) type Waiting = Box<dyn FnOnce(&mut BotsView, &mut Context<BotsView>)>;

/// How long a page that was never read may take before its computer is called slow, and how much
/// longer before it's said not to answer. (One is read in under a second.)
const SLOW_AFTER: Duration = Duration::from_secs(5);
const UNANSWERED_AFTER: Duration = Duration::from_secs(10);
/// How long a computer may take to wake. Its box gives up after as long.
const WAKES_WITHIN: Duration = Duration::from_secs(120);
/// How soon a computer that isn't reached yet (the app just opened, the Mac just woke) is asked
/// again, while the page still says it's being read.
const CONNECTING_AGAIN: Duration = Duration::from_secs(2);
/// How soon a page that couldn't be read is asked for again by itself.
const FAILED_AGAIN: Duration = Duration::from_secs(10);
/// How long a read nobody answered is still waited for, before it's asked again.
const UNANSWERED_AGAIN: Duration = Duration::from_secs(60);

impl BotsView {
    pub(crate) fn set_sandbox_bots(&mut self, statuses: crate::bot_face::SandboxBots, cx: &mut Context<Self>) {
        let changed = self.owner().is_some_and(|owner| self.sandbox_bots.get(&owner.id) != statuses.get(&owner.id));
        self.sandbox_bots = statuses;
        if changed {
            if self.snapshot().is_none() {
                self.read_overview(cx);
            }
            self.rebuild(cx);
        }
    }

    pub(super) fn owner(&self) -> Option<&Elsewhere> {
        let Shown::Elsewhere(id) = &self.shown else { return None };
        self.listed_there(id)
    }

    pub(super) fn page_key(&self) -> Option<(String, String)> {
        match &self.shown {
            Shown::Bot(id) => Some((String::new(), id.clone())),
            Shown::Elsewhere(id) => Some((self.owner()?.computer_key.clone(), id.clone())),
            _ => None,
        }
    }

    pub(super) fn snapshot(&self) -> Option<&BotPage> {
        let page = &self.overview.cache.get(&self.page_key()?)?.0;
        let session = match &self.shown {
            Shown::Bot(_) => &self.bot()?.session,
            Shown::Elsewhere(_) => &self.owner()?.session,
            _ => return None,
        };
        (session == &page.bot.session).then_some(page)
    }

    /// The quiet line under a section's title on the page shown: who didn't answer, or an older
    /// box's note.
    pub fn section_line(&self, id: &str) -> Option<String> {
        let section = self.snapshot()?.sections.iter().find(|section| section.id == id)?;
        section.partial.clone().or_else(|| section.note.clone()).filter(|_| section.failed.is_none())
    }

    /// Whether it takes no change now.
    pub(super) fn read_only(&self) -> bool {
        matches!(self.shown, Shown::Elsewhere(_))
            && self.owner().is_none_or(|owner| matches!(self.reach(), Reach::Away | Reach::Updating) || (!owner.unfinished && self.snapshot().is_none()))
    }

    /// How the shown bot's computer stands. A slow or failed read while connected changes nothing
    /// here: only the box's own word that the computer is away counts.
    pub(super) fn reach(&self) -> Reach {
        self.owner().map_or(Reach::There, |owner| self.reach_of(owner))
    }

    fn reach_of(&self, owner: &Elsewhere) -> Reach {
        if owner.updating {
            return Reach::Updating;
        }
        if !owner.away {
            return Reach::There;
        }
        match self.sandbox_bots.get(&owner.id) {
            None => Reach::Away,
            Some(status) if status.asleep && !self.waking.contains_key(&owner.computer_key) => Reach::Asleep,
            Some(_) => Reach::Waking,
        }
    }

    /// Whether nothing can be read from its computer now.
    pub(super) fn unreached(&self) -> bool {
        self.reach() != Reach::There
    }

    /// The computer it lives on, as it's named where a sentence starts.
    fn its_computer(&self) -> String {
        // (A computer's own name stays as it's written.)
        match self.owner().map(|owner| owner.computer.as_str()) {
            Some(name) if !name.trim().is_empty() => name.to_owned(),
            Some(name) => capitalized(computer_name(name)),
            None => capitalized(&self.this_box),
        }
    }

    /// Its computer beside its name, with why it can't be asked now.
    fn lives(&self, computer: &str) -> String {
        let why = match (self.reach(), self.owner().and_then(|owner| owner.last_seen)) {
            (Reach::There, _) => return computer.to_owned(),
            (Reach::Asleep, _) => "asleep".to_owned(),
            (Reach::Waking, _) => "waking up".to_owned(),
            (Reach::Updating, _) => "updating".to_owned(),
            (Reach::Away, Some(seen)) => format!("offline since {}", crate::time::when(seen, self.now())),
            (Reach::Away, None) => "offline".to_owned(),
        };
        format!("{computer}, {why}")
    }

    /// What that means for the page, at the end of its tab line.
    pub(super) fn standing(&self) -> Option<String> {
        let here = self.snapshot().is_some() || self.kept_notes().is_some();
        match self.reach() {
            Reach::There => self.overview.slow.then(|| format!("{} is taking longer than usual", self.its_computer())),
            Reach::Waking => Some(format!("Waking {}…", computer_name(&self.owner()?.computer))),
            Reach::Asleep if here => Some(format!("Saving a change wakes {}", computer_name(&self.owner()?.computer))),
            Reach::Updating | Reach::Away if here => Some(format!("Read only until {} is back", computer_name(&self.owner()?.computer))),
            _ => None,
        }
    }

    // MARK: Waking

    /// Runs a change on the computer `bot` lives on, once that's awake. One that doesn't wake is
    /// asked all the same: it fails as with any computer that's away, and what was written stays.
    pub(super) fn run_awake<T: Send + 'static>(
        &mut self,
        bot: &str,
        client: BoxClient,
        name: String,
        work: impl FnOnce(&BoxClient) -> T + Send + 'static,
        then: impl FnOnce(&mut BotsView, T, &mut Context<BotsView>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let sleeps = |owner: &&Elsewhere| matches!(self.reach_of(owner), Reach::Asleep | Reach::Waking);
        let Some(computer) = self.listed_there(bot).filter(sleeps).map(|owner| owner.computer_key.clone()) else {
            return self.run_on(client, name, work, then, cx);
        };
        self.wake(&computer, cx);
        if let Some(waiting) = self.waking.get_mut(&computer) {
            waiting.push(Box::new(move |this, cx| this.run_on(client, name, work, then, cx)));
        }
    }

    /// Asks for a sleeping computer to be woken. The bots' list says once it's back.
    fn wake(&mut self, computer: &str, cx: &mut Context<Self>) {
        if self.waking.contains_key(computer) {
            return;
        }
        self.waking.insert(computer.to_owned(), Vec::new());
        let (client, key) = (self.client.clone(), computer.to_owned());
        let task = cx.spawn(async move |this, cx| {
            let asked = key.clone();
            let accepted = cx.background_executor().spawn(async move { client.connect_computer(&asked) }).await;
            if accepted.is_ok() {
                cx.background_executor().timer(WAKES_WITHIN).await;
            }
            this.update(cx, |this, cx| {
                this.woke(&key, cx);
                this.rebuild(cx);
            })
            .ok();
        });
        self.tasks.insert(format!("wake/{computer}"), task);
    }

    /// It's back, or it didn't wake: what waited for it goes.
    fn woke(&mut self, computer: &str, cx: &mut Context<Self>) {
        self.tasks.remove(&format!("wake/{computer}"));
        for send in self.waking.remove(computer).unwrap_or_default() {
            send(self, cx);
        }
    }

    /// The bots' list changed: sends what waited for a computer that's back.
    pub(super) fn send_to_woken(&mut self, cx: &mut Context<Self>) {
        let back = |computer: &&String| self.bots().is_some_and(|said| said.elsewhere.iter().any(|bot| &&bot.computer_key == computer && !bot.away && !bot.updating));
        let woken: Vec<String> = self.waking.keys().filter(back).cloned().collect();
        for computer in woken {
            self.woke(&computer, cx);
        }
    }

    // MARK: Reading

    pub(super) fn computer(&self, bot: &Bot) -> String {
        self.owner()
            .map(|o| o.computer.clone())
            .or_else(|| bot.machine.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.this_box.clone())
    }

    pub(super) fn owner_client(&self) -> BoxClient {
        match self.owner() {
            Some(owner) => self.client.peer_for_owner(&owner.computer_key, &owner.computer),
            None if self.shown == Shown::New => self.form_client(),
            None => self.client.clone(),
        }
    }

    pub(super) fn partial_page(&self) -> bool {
        self.snapshot().is_some_and(|page| page.sections.iter().any(|section| section.partial.is_some()))
    }

    /// The first answer can arrive after the reconnect event, or without a
    /// change in reachability. Only a visible partial heading renews this timer.
    pub(super) fn follow_partial(&mut self, cx: &mut Context<Self>) {
        if !self.live || self.overview.reading || self.tasks.contains_key("partial-page") || self.unreached() {
            return;
        }
        let key = self.page_key();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
            this.update(cx, |this, cx| {
                this.tasks.remove("partial-page");
                if key == this.page_key() && this.partial_page() && !this.unreached() {
                    this.read_overview(cx);
                }
            }).ok();
        });
        self.tasks.insert("partial-page".into(), task);
    }

    /// Why the page can't be shown, where it was never read.
    pub(super) fn page_trouble(&self) -> Option<String> {
        if self.snapshot().is_some() {
            return None;
        }
        let computer = self.its_computer();
        if self.reach() == Reach::Asleep && self.overview.woken {
            Some(format!("{computer} didn’t wake up."))
        } else if self.overview.unanswered {
            Some(format!("{computer} isn’t answering. Kuvo keeps trying."))
        } else if self.overview.failed {
            Some(format!("{computer} couldn’t open this page. Kuvo keeps trying."))
        } else {
            None
        }
    }

    /// A tab whose words aren't here: why, or their shape while they come.
    pub(super) fn unread(&self, tab: Tab) -> Item {
        if matches!(self.reach(), Reach::Away | Reach::Updating) {
            return Item::OutOfReach(tab);
        }
        match self.page_trouble() {
            Some(words) => Item::NotRead { tab, words, retrying: self.overview.retrying },
            None => Item::Loading(tab),
        }
    }

    /// Forgets how the last read went, for a page that was never read: it's read anew.
    pub(super) fn forget_trouble(&mut self) {
        (self.overview.failed, self.overview.unanswered, self.overview.retrying) = (false, false, false);
        self.stop_waiting();
    }

    pub(super) fn stop_waiting(&mut self) {
        self.tasks.remove("page-wait");
        self.tasks.remove("page-again");
        self.overview.slow = false;
    }

    /// Says when a page that was never read is slow to come, and when nobody answers for it. It's
    /// still waited for, and reads made meanwhile (the bot's row changed) don't start the wait over.
    fn wait_for_page(&mut self, cx: &mut Context<Self>) {
        if self.tasks.contains_key("page-wait") || self.snapshot().is_some() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW_AFTER).await;
            this.update(cx, |this, cx| {
                this.overview.slow = !this.overview.unanswered;
                this.rebuild(cx);
            })
            .ok();
            cx.background_executor().timer(UNANSWERED_AFTER).await;
            this.update(cx, |this, cx| {
                this.tasks.remove("page-wait");
                this.overview.unanswered = true;
                this.overview.slow = false;
                this.overview.retrying = false;
                this.rebuild(cx);
            })
            .ok();
        });
        self.tasks.insert("page-wait".into(), task);
    }

    /// Asks again by itself. A trouble that's shown renews this only while it's drawn.
    pub(super) fn ask_again_later(&mut self, cx: &mut Context<Self>) {
        if self.tasks.contains_key("page-again") {
            return;
        }
        let wait = match (self.overview.reading, self.page_trouble()) {
            (true, _) => UNANSWERED_AGAIN,
            (false, None) => CONNECTING_AGAIN,
            (false, Some(_)) => FAILED_AGAIN,
        };
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.tasks.remove("page-again");
                if this.snapshot().is_none() && !this.unreached() {
                    this.read_overview(cx);
                }
            })
            .ok();
        });
        self.tasks.insert("page-again".into(), task);
    }

    pub(super) fn read_overview(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.page_key() else { return };
        self.tasks.remove("partial-page");
        self.tasks.remove("page-again");
        if self.unreached() {
            if self.read_only() {
                self.editor = None;
            }
            // It's read once its computer is back. One that sleeps is woken only for a page that
            // was never read here.
            self.tasks.remove("read-page");
            self.stop_waiting();
            self.overview.reading = false;
            self.overview.retrying = false;
            if self.reach() == Reach::Asleep
                && self.snapshot().is_none()
                && !std::mem::replace(&mut self.overview.woken, true)
                && let Some(computer) = self.owner().map(|owner| owner.computer_key.clone())
            {
                self.wake(&computer, cx);
            }
            return;
        }
        self.overview.reading = true;
        self.wait_for_page(cx);
        cx.notify();
        let requested = key.clone();
        let file = self.overview.memory.wanted.clone();
        self.run_on(
            self.owner_client(),
            "read-page",
            move |client| client.bot_page_with_memory(&requested.1, file.as_deref()),
            move |this, answer, cx| {
                this.overview.reading = false;
                if this.page_key().as_ref() != Some(&key) {
                    return;
                }
                this.overview.retrying = false;
                let unreached = matches!(answer, Err(Error::Unreachable(_) | Error::NotRunning(_)));
                if unreached && !key.0.is_empty() && this.snapshot().is_none() && this.page_trouble().is_none() && this.tasks.contains_key("page-wait") {
                    this.ask_again_later(cx);
                    return;
                }
                this.stop_waiting();
                this.overview.failed = answer.is_err();
                this.overview.unanswered = unreached;
                match answer {
                    Ok(mut page) => {
                        let notes = page.sections.iter().position(|section| section.id == "memory").map(|ix| page.sections.remove(ix));
                        this.took_page_notes(&key, &page.bot.session, notes, cx);
                        this.overview.cache.insert(key, (page, this.now()));
                    }
                    Err(_) if key.0.is_empty() => {
                        this.overview.cache.remove(&key);
                        let bot = key.1.clone();
                        this.run(
                            "read-work",
                            move |client| client.bot_work(&bot),
                            move |this, read, _| {
                                if this.page_key().as_ref() == Some(&key) {
                                    this.work = match read {
                                        Ok(work) => Reading::Ready(work),
                                        Err(e) => Reading::Failed(e.to_string()),
                                    };
                                }
                            },
                            cx,
                        );
                    }
                    Err(_) => {
                        this.editor = None;
                    }
                }
            },
            cx,
        );
    }

    #[cfg(feature = "shots")]
    pub fn show_tab(&mut self, word: &str, cx: &mut Context<Self>) {
        let tab = [Tab::Work, Tab::Job, Tab::Memory, Tab::Settings].into_iter().find(|tab| tab.word() == word).expect("one of its tabs");
        self.pick_tab(tab, cx);
    }

    pub(super) fn pick_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.queue_profile(&ProfileField::INLINE, false, cx);
        self.leave_note(cx);
        self.leave_job();
        self.selection.clear();
        self.overview.confirm = None;
        if self.overview.tab != tab {
            // From where its views start, with who it is still over them where that's in view.
            if self.tabs_stuck()
                && let Some(ix) = self.items.iter().position(|item| matches!(item, Item::Tabs))
            {
                self.list.scroll_to(gpui::ListOffset { item_ix: ix, offset_in_item: page::OVER_TABS });
            }
            self.overview.tab = tab;
        }
        match tab {
            Tab::Memory => self.show_notes(cx),
            Tab::Settings => self.need_offers(cx),
            _ => {}
        }
        self.rebuild(cx);
    }

    pub(super) fn page_action(&mut self, row: PageRow, cx: &mut Context<Self>) {
        match (row.kind.as_str(), row.action.as_deref()) {
            ("source" | "wake" | "watch", Some(_)) => {}
            (_, Some("session")) => return self.act(Act::OpenSession(row.id), cx),
            (_, Some("item")) => return cx.emit(BotsEvent::Item(row.id)),
            _ => return,
        }
        if self.read_only()
            || self.unreached()
            || !self
                .snapshot()
                .is_some_and(|page| page.sections.iter().any(|section| section.rows.contains(&row)))
        {
            return;
        }
        let Some(bot) = self.bot() else { return };
        let (id, session) = (bot.id.clone(), bot.session.clone());
        if self.change_pending(&id) {
            return;
        }
        let cancel = match row.kind.as_str() {
            "wake" => row.action.clone().map(Cancel::Wake),
            "watch" => row.action.clone().map(Cancel::Watch),
            _ => None,
        };
        if cancel.is_some() && cancel != self.overview.confirm {
            self.overview.confirm = cancel;
            self.rebuild(cx);
            return;
        }
        self.overview.confirm = None;
        let key = format!("{id}/work");
        self.set_busy(&key, "Saving…");
        let shown = self.shown.clone();
        self.run_on(
            self.owner_client(),
            key.clone(),
            move |client| match cancel {
                Some(cancel) => client.cancel_wake(&session, &cancel),
                None => client.bot_source(&id, &row.id, row.action.as_deref() == Some("add")),
            },
            move |this, result, cx| {
                this.done(&key);
                if this.shown == shown {
                    if let Err(error) = result {
                        this.problem = Some(error.to_string())
                    }
                    this.read_overview(cx);
                }
            },
            cx,
        );
        self.rebuild(cx);
    }

    /// What's over the page's tabs, for a bot as it's known here.
    fn headed(&self, id: &str, name: &str, look: Option<Look>, job: &str, computer: &str) -> Item {
        Item::Head(Box::new(Headed {
            id: id.to_owned(),
            name: name.to_owned(),
            look,
            job: job.to_owned(),
            lives: self.lives(computer),
        }))
    }

    /// The page of a bot that nothing was read of yet but its row.
    pub(super) fn unread_items(&self, there: &There, cx: &App) -> Vec<Item> {
        let computer = computer_name(&there.computer);
        let mut items = vec![self.headed(&there.id, &there.name, there.look.clone(), &there.job, computer), Item::Tabs];
        items.extend(self.notices(&there.id));
        match self.overview.tab {
            Tab::Memory => items.extend(self.memory_items(cx)),
            tab => items.push(self.unread(tab)),
        }
        items.push(Item::End);
        items
    }

    pub(super) fn overview_items(&self, bot: &Bot, cx: &App) -> Vec<Item> {
        let mut items = vec![self.headed(&bot.id, &bot.name, Some(bot.look.clone()), &bot.job, &self.computer(bot)), Item::Tabs];
        items.extend(self.notices(&bot.id));
        match self.overview.tab {
            Tab::Settings => {
                items.push(Item::Profile);
                if matches!(self.templates, Reading::Failed(_)) || matches!(self.offered, Reading::Failed(_)) {
                    items.push(Item::Failed {
                        key: "offers-failed".into(),
                        words: "Couldn’t load models, personalities and avatars.".into(),
                    });
                }
                items.push(Item::Group("Setup".into()));
                let mut rows = self.setting_rows(bot);
                let source = self.move_source(&bot.id);
                let can_move = !self.read_only() && (self.owner().is_none() || source.is_some());
                rows.push(Self::computer_row(&bot.id, &self.computer(bot), source, can_move));
                let folder = bot.project.clone().unwrap_or_else(|| "A folder of its own".into());
                rows.push(Row {
                    key: "bot-works".into(),
                    title: "Works in".into(),
                    detail: String::new(),
                    control: Control::Text(folder),
                });
                let count = rows.len();
                items.extend(rows.into_iter().enumerate().map(|(ix, row)| Item::Row {
                    row: Box::new(row),
                    first: ix == 0,
                    last: ix + 1 == count,
                }));
                items.push(Item::Group("Delete Bot".into()));
                let mut row = delete_row();
                row.title = format!("Delete {}", bot.name);
                row.detail = format!("Stops its wake-ups and watches and removes it from {}.", self.computer(bot));
                items.push(Item::Row {
                    row: Box::new(row),
                    first: true,
                    last: true,
                });
            }
            Tab::Job => items.push(Item::Job(self.job_body())),
            Tab::Memory => items.extend(self.memory_items(cx)),
            Tab::Work => {
                if let Some(page) = self.snapshot() {
                    for section in &page.sections {
                        if section.id == "choices" {
                            continue;
                        }
                        if let Some(words) = section.failed.clone() {
                            items.push(Item::Heading(section.id.clone(), section.title.clone(), None));
                            items.push(Item::Failed {
                                key: format!("{}-failed", section.id),
                                words,
                            });
                            continue;
                        }
                        let limit = match section.id.as_str() {
                            "sessions" => 4,
                            "queue" => 3,
                            _ => usize::MAX,
                        };
                        let more = section.more.clone().filter(|_| !self.overview.expanded.contains(&section.id));
                        let n = if more.is_some() {
                            limit.min(section.rows.len())
                        } else {
                            section.rows.len()
                        };
                        items.push(Item::Heading(section.id.clone(), section.title.clone(), self.section_line(&section.id)));
                        if let Some(words) = section.empty.clone() {
                            items.push(Item::Note {
                                key: if section.id == "sessions" {
                                    "work-none".into()
                                } else {
                                    format!("{}-empty", section.id)
                                },
                                words,
                                busy: false,
                            });
                        }
                        for (i, row) in section.rows.iter().take(n).enumerate() {
                            items.push(Item::WorkRow(row.clone(), i == 0, i + 1 == n && more.is_none()));
                        }
                        if let Some(label) = more {
                            items.push(Item::Expand(section.id.clone(), label))
                        }
                    }
                } else if self.overview.failed && self.owner().is_none() {
                    items.extend(self.legacy_sessions());
                } else {
                    items.push(self.unread(Tab::Work));
                }
            }
        }
        items.push(Item::End);
        items
    }
}
