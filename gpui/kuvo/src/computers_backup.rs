//! A computer's backups on its page: one row, as its own box says it (PROTOCOL.md, "Backups"),
//! read as the page opens and again while a backup runs, with Back Up Now (or Try Again) where
//! the box offers it. Every word and state is the box's; this draws them.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Styled, Task, div, prelude::FluentBuilder as _};
use kuvo_box::BoxClient;
use kuvo_box::accounts::said;
use kuvo_box::areas::Computer;
use kuvo_box::backups::{BackupRow, BackupTone};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, ListRow, StyledType, TypeSize,
    button::{Button, ButtonSize},
    small::spinner,
};

use super::{ComputersView, Item, Shown};

/// How soon a row that says a backup is under way is read again.
const AGAIN: Duration = Duration::from_secs(3);

/// Each computer's backup row as its box last said it (by the page's key for it), which pages
/// asked since they opened, and what's under way.
#[derive(Default)]
pub(super) struct Backups {
    rows: HashMap<String, BackupRow>,
    asked: HashSet<String>,
    reads: HashMap<String, Task<()>>,
    /// Back Up Now asked, until the box answers.
    starting: HashMap<String, Option<Task<()>>>,
}

impl Backups {
    /// Another page opened: each computer's row is asked again as its page shows (what was said
    /// stays drawn meanwhile).
    pub(super) fn page_changed(&mut self) {
        self.asked.clear();
    }
}

/// The page's key for a computer's row: the one this window shows, else its key.
fn row_key(computer: &Computer) -> String {
    if computer.here { "here".into() } else { computer.key.clone() }
}

impl ComputersView {
    /// The computer whose page is shown, if one is.
    fn shown_computer(&self) -> Option<Computer> {
        match &self.shown {
            Shown::This => Some(self.this()),
            Shown::Computer(key) => self.other(key).or_else(|| self.paired(key)),
            _ => None,
        }
    }

    /// A computer's own box, where it can be asked: this window's, else that computer's, over
    /// the relay; none while it's away or still being made.
    fn backup_client(&self, computer: &Computer) -> Option<BoxClient> {
        if computer.here {
            return Some(self.client.clone());
        }
        if computer.reach == "away" || computer.key.starts_with("sandbox:") {
            return None;
        }
        self.client.peer(&computer.key)
    }

    /// Asks the shown computer's box for its backup row, once a page (and again while one runs).
    /// In the app, off this thread, drawn as it comes; in tests and shots, at once, so the page
    /// built next has it.
    pub(super) fn read_backup_shown(&mut self, cx: &mut Context<Self>) {
        let Some(computer) = self.shown_computer() else { return };
        let key = row_key(&computer);
        let Some(client) = self.backup_client(&computer) else { return };
        if !self.backups.asked.insert(key.clone()) {
            return;
        }
        if !self.live {
            let read = client.backup_row();
            self.take_backup(key, read);
            return;
        }
        let asked = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.backup_row() }).await;
            let running = matches!(&read, Ok(Some(row)) if row.running);
            // (Its own handle stays in `reads` until a newer read replaces it: dropping it here
            // would cancel this task before it reads again.)
            this.update(cx, |this, cx| {
                this.take_backup(asked.clone(), read);
                this.rebuild(cx);
            })
            .ok();
            // (Under way: read again shortly, while its page is still shown.)
            if running {
                cx.background_executor().timer(AGAIN).await;
                this.update(cx, |this, cx| {
                    this.backups.asked.remove(&asked);
                    this.rebuild(cx);
                })
                .ok();
            }
        });
        self.backups.reads.insert(key, task);
    }

    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// What the box said: its row; none where it says none (an older box); a read that failed
    /// keeps what it said before.
    fn take_backup(&mut self, key: String, read: kuvo_box::Result<Option<BackupRow>>) {
        match read {
            Ok(Some(row)) => {
                self.backups.rows.insert(key, row);
            }
            Ok(None) => {
                self.backups.rows.remove(&key);
            }
            Err(_) => {}
        }
    }

    /// The computer's backup row on its page, where its box said one.
    pub(super) fn backup_item(&self, computer: &Computer) -> Option<Item> {
        let key = row_key(computer);
        let row = self.backups.rows.get(&key)?.clone();
        Some(Item::Backup { busy: self.backups.starting.contains_key(&key), key, row })
    }

    /// Back Up Now (or Try Again), as the row offered it: asked of that computer's box, which
    /// answers at once; the row is read again, and says it's under way.
    fn back_up_now(&mut self, key: String, cx: &mut Context<Self>) {
        if self.backups.starting.contains_key(&key) {
            return;
        }
        let Some(client) = self.shown_computer().filter(|computer| row_key(computer) == key).and_then(|computer| self.backup_client(&computer)) else { return };
        let on = self.shown.clone();
        let then = move |this: &mut ComputersView, done: kuvo_box::Result<bool>, key: String, cx: &mut Context<ComputersView>| {
            this.backups.starting.remove(&key);
            if let Err(error) = done {
                this.problem = Some((on, said(&error)));
            }
            this.backups.asked.remove(&key);
            this.rebuild(cx);
        };
        if !self.live {
            let done = client.back_up_now();
            return then(self, done, key, cx);
        }
        let asked = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { client.back_up_now() }).await;
            this.update(cx, |this, cx| then(this, done, asked, cx)).ok();
        });
        self.backups.starting.insert(key, Some(task));
        self.rebuild(cx);
    }

    /// What the row says, as it's drawn: its words, and its tone (`calm`, `warning`, `off`).
    pub(super) fn backup_said(&self, row: &BackupRow) -> (String, String) {
        let now = self.now.unwrap_or_else(crate::time::now_ms);
        let words = row.words.iter().map(|word| crate::rail::written(word, now)).collect();
        let tone = match row.tone {
            BackupTone::Calm => "calm",
            BackupTone::Warning => "warning",
            BackupTone::Off => "off",
        };
        (words, tone.into())
    }

    /// The row: its words in the box's tone (amber where the last try failed, muted where backups
    /// are off), a spinner while one runs, and the box's one action, quiet, at its right.
    pub(super) fn backup_row(&mut self, key: String, row: BackupRow, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (words, tone) = self.backup_said(&row);
        let color = match row.tone {
            BackupTone::Calm => c.text,
            BackupTone::Warning => c.warning_text,
            BackupTone::Off => c.text_muted,
        };
        let mark: Option<AnyElement> = if row.running {
            Some(spinner("computer-backup-spin", IconSize::Nav, c.text_muted).into_any_element())
        } else if row.tone == BackupTone::Warning {
            Some(Icon::new(IconName::Warning).color(c.warning).into_any_element())
        } else {
            None
        };
        let action = row.action.clone().filter(|_| !row.running).map(|action| {
            let button = Button::new("computer-backup-action", action.label).ghost().size(ButtonSize::Small);
            let button = if busy { button.disabled(true).loading(true) } else { button.on_click(cx.listener(move |this, _, _, cx| this.back_up_now(key.clone(), cx))) };
            div().debug_selector(|| "computer-backup-action".into()).flex_none().child(button)
        });
        let selector = format!("computer-backup-{tone}");
        // (Its words in the box's tone, in a title's place: the row is the one line.)
        ListRow::new("computer-backup", "")
            .selector("computer-backup")
            .in_card(true, false)
            .when_some(mark, |row, mark| row.start_slot(mark))
            .body(div().debug_selector(move || selector).min_w_0().truncate().text_ui(TypeSize::Body).text_color(color).child(words))
            .when_some(action, |row, action| row.end_slot(action))
            .into_any_element()
    }
}
