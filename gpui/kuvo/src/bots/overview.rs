//! The selected owner's page. A cached reading can be shown while disconnected,
//! but it can never grant permission to edit.
use super::*;
use kuvo_box::Error;
use kuvo_box::bots::BotPage;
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
    /// The user opened it, or asked for it again, and it wasn't read since: a page that was never
    /// read here wakes its computer once for that, and never by itself.
    pub opened: bool,
    /// Its computer sleeps and nothing of the page was ever read here, so it was woken for it.
    pub woken: bool,
    pub sessions: work::AllSessions,
    pub confirm: Option<Cancel>,
    /// The watch (its letters) it asks to allow.
    pub allowing: Option<String>,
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

/// How long a page that was never read may take before its computer is called slow, and how much
/// longer before it's said not to answer. (One is read in under a second.)
const SLOW_AFTER: Duration = Duration::from_secs(5);
const UNANSWERED_AFTER: Duration = Duration::from_secs(10);
/// How long the bots' list may take to say that a computer that was woken is back.
const BACK_WITHIN: Duration = Duration::from_secs(30);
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
        section.partial.clone().or_else(|| section.note.clone()).filter(|words| section.failed.is_none() && !words.is_empty())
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
            Some(status) if status.asleep && !self.waking.contains(&owner.computer_key) && !self.waking_to_move.contains(&owner.id) => Reach::Asleep,
            Some(_) => Reach::Waking,
        }
    }

    /// Whether the page shows a bot whose computer sleeps.
    pub fn asleep(&self) -> bool {
        self.reach() == Reach::Asleep
    }

    /// Whether nothing can be read from its computer now.
    pub(super) fn unreached(&self) -> bool {
        self.reach() != Reach::There
    }

    /// Its computer's name while what's shown of the bot is only what was so when that was last
    /// online. (One that sleeps does nothing meanwhile.)
    pub(super) fn last_known(&self) -> Option<&str> {
        matches!(self.reach(), Reach::Away | Reach::Updating).then(|| self.owner().map(|owner| computer_name(&owner.computer)))?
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
            // (Its move says it already.)
            Reach::Waking if self.owner().is_some_and(|owner| self.waking_to_move.contains(&owner.id)) => None,
            Reach::Waking => Some(format!("Waking {}…", computer_name(&self.owner()?.computer))),
            // (What its Settings change waits here for it, so it isn't woken for that.)
            Reach::Asleep if here && self.overview.tab != Tab::Settings => Some(format!("Saving a change wakes {}", computer_name(&self.owner()?.computer))),
            Reach::Updating | Reach::Away if here => Some(format!("Read only until {} is back", computer_name(&self.owner()?.computer))),
            _ => None,
        }
    }

    // MARK: Waking

    /// Whether the computer `bot` lives on sleeps, or is on its way back, as either list says: one
    /// that fell asleep a moment ago may be in the computers' before the bots'.
    pub(super) fn sleeps(&self, bot: &str) -> bool {
        self.listed_there(bot).is_some_and(|owner| {
            matches!(self.reach_of(owner), Reach::Asleep | Reach::Waking) || self.client.peer_for_owner(&owner.computer_key, &owner.computer).asleep()
        })
    }

    /// Who takes a change to the bot shown that can wait: this computer's box while the bot's own
    /// sleeps. It holds the change and hands it over when that's next awake.
    pub(super) fn change_client(&self) -> BoxClient {
        match self.owner() {
            Some(owner) if !self.sleeps(&owner.id) => self.client.peer_for_owner(&owner.computer_key, &owner.computer),
            _ => self.client.clone(),
        }
    }

    /// Runs a change that needs the computer `bot` lives on. One that sleeps is woken for it, once
    /// for everything asked meanwhile; where it doesn't wake nothing was sent, and `unsent` says so.
    pub(super) fn run_there<T: Send + 'static>(
        &mut self,
        bot: &str,
        client: BoxClient,
        name: String,
        work: impl FnOnce(&BoxClient) -> T + Send + 'static,
        unsent: impl FnOnce(Error) -> T + 'static,
        then: impl FnOnce(&mut BotsView, T, &mut Context<BotsView>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(computer) = self.listed_there(bot).map(|owner| owner.computer_key.clone()).filter(|_| client.asleep()) else {
            return self.run_on(client, name, work, then, cx);
        };
        self.waking.insert(computer.clone());
        let key = name.clone();
        let task = cx.spawn(async move |this, cx| {
            let awake = client.wake().await;
            this.update(cx, |this, cx| {
                this.woke(computer, awake.is_ok(), cx);
                match awake {
                    Ok(()) => this.run_on(client, name, work, then, cx),
                    Err(error) => {
                        then(this, unsent(error), cx);
                        this.rebuild(cx);
                    }
                }
            })
            .ok();
        });
        self.tasks.insert(format!("wake/{key}"), task);
    }

    /// Wakes the computer of a page the user opened that was never read here: there's nothing to
    /// show of it otherwise. The bots' list says it sleeps, whether or not the computers' has come,
    /// and says once it's back: it's read then.
    fn wake_to_read(&mut self, computer: String, cx: &mut Context<Self>) {
        let client = self.owner_client();
        self.waking.insert(computer.clone());
        let key = format!("wake/{computer}");
        let task = cx.spawn(async move |this, cx| {
            let awake = client.wake_from_standby().await;
            this.update(cx, |this, cx| {
                this.woke(computer, awake.is_ok(), cx);
                this.rebuild(cx);
            })
            .ok();
        });
        self.tasks.insert(key, task);
    }

    /// Its wake ended. One that's up is said to be waking until the bots' list says it's back.
    fn woke(&mut self, computer: String, up: bool, cx: &mut Context<Self>) {
        if !up {
            self.waking.remove(&computer);
            return;
        }
        let key = format!("back/{computer}");
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BACK_WITHIN).await;
            this.update(cx, |this, cx| {
                if this.waking.remove(&computer) {
                    this.rebuild(cx);
                }
            })
            .ok();
        });
        self.tasks.insert(key, task);
    }

    /// The bots' list changed: those it says are back aren't waking any more.
    pub(super) fn forget_woken(&mut self) {
        let Reading::Ready(said) = &self.said else { return };
        let elsewhere = &said.elsewhere;
        self.waking.retain(|computer| !elsewhere.iter().any(|bot| &bot.computer_key == computer && !bot.away && !bot.updating));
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

    pub fn read_overview(&mut self, cx: &mut Context<Self>) {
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
                && std::mem::take(&mut self.overview.opened)
                && let Some(computer) = self.owner().map(|owner| owner.computer_key.clone())
            {
                self.overview.woken = true;
                self.wake_to_read(computer, cx);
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
                        this.sessions_changed(&page, cx);
                        let notes = page.sections.iter().position(|section| section.id == "memory").map(|ix| page.sections.remove(ix));
                        this.took_page_notes(&key, &page.bot.session, notes, cx);
                        this.overview.cache.insert(key, (page, this.now()));
                    }
                    Err(_) => this.editor = None,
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

    pub(crate) fn show_settings(&mut self, cx: &mut Context<Self>) {
        self.pick_tab(Tab::Settings, cx);
    }

    pub(super) fn pick_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.queue_profile(&ProfileField::INLINE, false, cx);
        self.leave_note(cx);
        self.leave_job();
        self.selection.clear();
        (self.overview.confirm, self.overview.allowing) = (None, None);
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
                items.extend(self.setting_rows(bot).into_iter().map(|row| Item::Row(Box::new(row))));
                let failed = match (&self.offered, &self.templates) {
                    (Reading::Failed(_), Reading::Failed(_)) => Some("models, personalities and avatars"),
                    (Reading::Failed(_), _) => Some("models"),
                    (_, Reading::Failed(_)) => Some("personalities and avatars"),
                    _ => None,
                };
                items.extend(failed.map(|what| Item::Failed { key: "offers-failed".into(), words: format!("Couldn’t load {what}.") }));
                items.push(Item::Row(Box::new(delete_row(&bot.name))));
            }
            Tab::Job => items.push(Item::Job(self.job_body())),
            Tab::Memory => items.extend(self.memory_items(cx)),
            Tab::Work => items.extend(self.work_items()),
        }
        items.push(Item::End);
        items
    }
}
