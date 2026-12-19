//! The selected owner's page. A cached reading can be shown while disconnected,
//! but it can never grant permission to edit.
use super::*;
use kuvo_box::bots::{BotPage, PageRow};
use kuvo_box::wakes::Cancel;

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
    pub expanded: Vec<String>,
    pub confirm: Option<Cancel>,
    pub memory: bool,
}

impl BotsView {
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

    pub(super) fn read_overview(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.page_key() else { return };
        if self.offline_line().is_some() {
            self.editor = None;
        }
        let requested = key.clone();
        self.run_on(
            self.owner_client(),
            "read-page",
            move |client| client.bot_page(&requested.1),
            move |this, answer, cx| {
                if this.page_key().as_ref() != Some(&key) {
                    return;
                }
                this.overview.failed = answer.is_err();
                match answer {
                    Ok(page) => {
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

    pub(super) fn pick_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.queue_profile(&ProfileField::ALL, false, cx);
        self.overview.tab = tab;
        self.overview.confirm = None;
        self.overview.memory = false;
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
        if let Some(line) = self.offline_line() {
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
            tab => {
                if tab == Tab::Job {
                    items.push(Item::Prose {
                        memory: false,
                        text: bot.job_details.clone(),
                    });
                }
                if let Some(page) = self.snapshot() {
                    for section in &page.sections {
                        if section.id == "choices"
                            || (section.id == "memory") != (tab == Tab::Memory)
                            || (tab == Tab::Job && section.id != "sources")
                        {
                            continue;
                        }
                        if let Some(words) = section.failed.clone() {
                            // (Its read failed: the error state, and Try Again reads the page again.)
                            items.push(Item::Heading(section.id.clone(), section.title.clone(), None));
                            items.push(Item::Failed {
                                key: format!("{}-failed", section.id),
                                words,
                            });
                            continue;
                        }
                        if section.id == "memory"
                            && let Some(file) = section.rows.first()
                        {
                            items.push(Item::Prose {
                                memory: true,
                                text: file.detail.clone(),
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
                } else if tab == Tab::Job {
                    // The job is also in the ordinary bot list on older computers.
                } else if self.overview.failed && tab == Tab::Work {
                    items.extend(self.legacy_sessions());
                } else if self.overview.failed {
                    items.push(Item::Failed {
                        key: "memory-failed".into(),
                        words: "Couldn’t read memory.".into(),
                    });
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
