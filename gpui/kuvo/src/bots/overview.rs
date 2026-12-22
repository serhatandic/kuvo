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

#[derive(Default)]
pub(super) struct Overview {
    pub tab: Tab,
    pub cache: HashMap<(String, String), (BotPage, f64)>,
    pub failed: bool,
    pub reading: bool,
    /// Nobody answered: the read is taking too long, or its computer couldn't be reached.
    pub unanswered: bool,
    /// Try Again was pressed, and its answer isn't here yet.
    pub retrying: bool,
    pub expanded: Vec<String>,
    pub confirm: Option<Cancel>,
    pub memory: MemorySelection,
}

#[derive(Default)]
pub(super) struct MemorySelection {
    pub file: Option<String>,
    pub loading: bool,
    pub folded: bool,
}

/// How long a page that was never read may take before it says so. (One is read in under a second.)
const UNANSWERED_AFTER: Duration = Duration::from_secs(15);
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

    pub(super) fn read_only(&self) -> bool {
        matches!(self.shown, Shown::Elsewhere(_))
            && self.owner().is_none_or(|o| o.away || o.updating || (!o.unfinished && self.snapshot().is_none()))
    }

    /// The one quiet line while its computer is away or updating. A slow or failed read while
    /// connected says nothing here: only the box's own word that the computer is away counts.
    pub(super) fn offline_line(&self) -> Option<String> {
        let owner = self.owner().filter(|o| o.away || o.updating)?;
        let name = computer_name(&owner.computer);
        Some(if owner.updating {
            format!("{name} is updating · changes wait until it’s back")
        } else if let Some(seen) = owner.last_seen {
            format!("{name} is offline since {} · changes wait until it’s back", crate::time::clock(seen))
        } else {
            format!("{name} is offline · changes wait until it’s back")
        })
    }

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
        if !self.live || self.overview.reading || self.tasks.contains_key("partial-page") || self.offline_line().is_some() {
            return;
        }
        let key = self.page_key();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
            this.update(cx, |this, cx| {
                this.tasks.remove("partial-page");
                if key == this.page_key() && this.partial_page() && this.offline_line().is_none() {
                    this.read_overview(cx);
                }
            }).ok();
        });
        self.tasks.insert("partial-page".into(), task);
    }

    /// Why the page can't be shown, where it was never read. What's known of the bot stays over it.
    pub(super) fn page_trouble(&self) -> Option<Item> {
        if self.snapshot().is_some() {
            return None;
        }
        // (A computer's own name stays as it's written.)
        let computer = match self.owner().map(|owner| owner.computer.as_str()) {
            Some(name) if !name.trim().is_empty() => name.to_owned(),
            Some(name) => capitalized(computer_name(name)),
            None => capitalized(&self.this_box),
        };
        let words = if self.overview.unanswered {
            format!("{computer} isn’t answering. Kuvo keeps trying.")
        } else if self.overview.failed {
            format!("{computer} couldn’t open this page. Kuvo keeps trying.")
        } else {
            return None;
        };
        Some(Item::Failed { key: "page-failed".into(), words })
    }

    /// Forgets how the last read went, for a page that was never read: it's read anew.
    pub(super) fn forget_trouble(&mut self) {
        (self.overview.failed, self.overview.unanswered, self.overview.retrying) = (false, false, false);
        self.stop_waiting();
    }

    pub(super) fn stop_waiting(&mut self) {
        self.tasks.remove("page-wait");
        self.tasks.remove("page-again");
    }

    /// Says when nobody answers for a page that was never read. It's still waited for, and reads
    /// made meanwhile (the bot's row changed) don't start the wait over.
    fn wait_for_page(&mut self, cx: &mut Context<Self>) {
        if self.tasks.contains_key("page-wait") || self.snapshot().is_some() || self.offline_line().is_some() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNANSWERED_AFTER).await;
            this.update(cx, |this, cx| {
                this.tasks.remove("page-wait");
                this.overview.unanswered = true;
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
                if this.snapshot().is_none() && this.offline_line().is_none() {
                    this.read_overview(cx);
                }
            })
            .ok();
        });
        self.tasks.insert("page-again".into(), task);
    }

    pub(super) fn read_overview(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.page_key() else { return };
        if self.offline_line().is_some() {
            self.editor = None;
        }
        self.tasks.remove("partial-page");
        self.tasks.remove("page-again");
        self.overview.reading = true;
        self.wait_for_page(cx);
        cx.notify();
        let requested = key.clone();
        let file = self.overview.memory.file.clone();
        self.run_on(
            self.owner_client(),
            "read-page",
            move |client| client.bot_page_with_memory(&requested.1, file.as_deref()),
            move |this, answer, cx| {
                this.overview.reading = false;
                if this.page_key().as_ref() != Some(&key) {
                    return;
                }
                this.overview.memory.loading = false;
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
                    Ok(page) => {
                        // A file can disappear between reads. Keep the owner's fallback
                        // instead of requesting the missing file again on every refresh.
                        if let Some(file) = &this.overview.memory.file
                            && let Some(section) = page.sections.iter().find(|s| s.id == "memory")
                            && !section.rows.iter().any(|row| &row.title == file)
                        {
                            this.overview.memory = Default::default();
                        }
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
    pub fn show_bot_text(&mut self, memory: bool, cx: &mut Context<Self>) {
        self.pick_tab(if memory { Tab::Memory } else { Tab::Job }, cx);
    }

    pub(super) fn pick_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.queue_profile(&ProfileField::ALL, false, cx);
        self.overview.tab = tab;
        self.overview.confirm = None;
        self.list.scroll_to(gpui::ListOffset::default());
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

    pub(super) fn overview_items(&self, bot: &Bot) -> Vec<Item> {
        let mut items = vec![];
        if let Some(line) = self.offline_line().filter(|_| !self.sandbox_bots.contains_key(&bot.id)) {
            items.push(Item::Away(line));
        }
        items.push(Item::Head(Box::new(bot.clone())));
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
            Tab::Job => items.push(Item::Job),
            Tab::Memory if self.overview.memory.loading => items.push(Item::Note {
                key: "memory-loading".into(),
                words: "Loading memory…".into(),
                busy: true,
            }),
            tab => {
                if let Some(page) = self.snapshot() {
                    for section in &page.sections {
                        if section.id == "choices" || (section.id == "memory") != (tab == Tab::Memory) {
                            continue;
                        }
                        let memory_rows = section.id == "memory" && !section.rows.is_empty();
                        if let Some(words) = section.failed.clone() {
                            items.push(Item::Heading(section.id.clone(), section.title.clone(), None));
                            items.push(Item::Failed {
                                key: format!("{}-failed", section.id),
                                words,
                            });
                            // A failed file read still leaves the other memory files available.
                            if !memory_rows {
                                continue;
                            }
                        }
                        if memory_rows {
                            if section.failed.is_none() && self.overview.failed && self.offline_line().is_none() {
                                items.push(Item::Failed { key: "memory-failed".into(), words: "Couldn’t refresh memory.".into() });
                            }
                            if let Some(words) = self.section_line(&section.id) {
                                items.push(Item::Note { key: "memory-note".into(), words, busy: false });
                            }
                            for (i, row) in section.rows.iter().enumerate() {
                                let last = i + 1 == section.rows.len();
                                let open = !self.overview.memory.folded && matches!(row.action.as_deref(), Some("edit" | "open"));
                                items.push(Item::MemoryFile { file: row.title.clone(), name: row.label.clone(), first: i == 0, last: last && !open, open });
                                if open {
                                    items.push(Item::MemoryEditor { last });
                                }
                            }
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
                } else if self.overview.failed && tab == Tab::Work {
                    items.extend(self.legacy_sessions());
                } else if self.overview.failed {
                    items.push(Item::Failed {
                        key: "memory-failed".into(),
                        words: "Couldn’t read memory.".into(),
                    });
                } else if let Some(trouble) = self.page_trouble() {
                    items.push(trouble);
                } else {
                    items.push(Item::Note {
                        key: "page-pending".into(),
                        words: "Loading…".into(),
                        busy: true,
                    });
                }
            }
        }
        items.push(Item::End);
        items
    }
}
