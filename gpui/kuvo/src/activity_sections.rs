//! Which sections the activity card shows: a setting this computer's box keeps (its Activity Card
//! COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
//! page, a switch a section; an older box's Conversations page), so the card is the same in every conversation and
//! in every app reading that box, and Settings shows the same switches. The card follows the page
//! while it's open; between openings the last word heard is drawn at once.
use std::collections::HashMap;

use gpui::{App, Context, Global, Task};
use kuvo_box::follow::Followed;
use kuvo_box::settings_pages::{Changed, Page};
use kuvo_box::{BoxClient, Follow};
use serde_json::Value;

/// The box's page the switches are on.
const PAGE: &str = "activity";
/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
/// Where an older box keeps them, on its Conversations page.
const OLDER_PAGE: &str = "conversations";

/// A section of the card, in the order the card draws them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Section {
    Context,
    WakeUps,
    Outputs,
    Pictures,
    Sessions,
    Subagents,
    SideChats,
    Processes,
}

impl Section {
    pub const ALL: [Section; 8] = [Self::Context, Self::WakeUps, Self::Outputs, Self::Pictures, Self::Sessions, Self::Subagents, Self::SideChats, Self::Processes];

    /// Its id, as the box names it (and the card's selectors).
    pub fn id(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::WakeUps => "wake-ups",
            Self::Outputs => "outputs",
            Self::Pictures => "pictures",
            Self::Sessions => "sessions",
            Self::Subagents => "subagents",
            Self::SideChats => "side-chats",
            Self::Processes => "processes",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Context => "Context",
            Self::WakeUps => "Wake-ups & Watches",
            Self::Outputs => "Outputs",
            Self::Pictures => "Pictures",
            Self::Sessions => "Sessions",
            Self::Subagents => "Subagents",
            Self::SideChats => "Side chats",
            Self::Processes => "Processes",
        }
    }

    fn row(self) -> String {
        format!("activity-{}", self.id())
    }

    /// Shown before any choice (and where the box keeps none): what's live, and Outputs.
    fn shown_at_first(self) -> bool {
        self != Self::SideChats
    }
}

/// The last word heard of the switches, app-wide, so a card opening draws it at once.
#[derive(Default)]
struct Heard(HashMap<Section, bool>);

impl Global for Heard {}

/// Whether the card shows `section`, as last heard from its box (before then: as at first).
pub fn shown(section: Section, cx: &App) -> bool {
    cx.try_global::<Heard>().and_then(|heard| heard.0.get(&section).copied()).unwrap_or(section.shown_at_first())
}

/// The card's sections as its box says, followed while the card's open.
pub struct Sections {
    client: BoxClient,
    live: bool,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// The page the switches are read from ([`PAGE`], or an older box's).
    page: &'static str,
    /// The box said it has no [`PAGE`].
    older: bool,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// Each switch's revision, as last read; none: its box doesn't keep them (an older box), and
    /// a choice holds only while the app runs.
    revisions: HashMap<Section, String>,
    /// The box has answered (or couldn't): until then, the last word heard.
    heard: bool,
    /// Why the last choice didn't take, in its box's words.
    pub failure: Option<String>,
    _follow: Option<(Follow<Followed<Page>>, Task<()>)>,
    tasks: Vec<Task<()>>,
}

impl Sections {
    /// Follows `client`'s switches (`live`; else reads them at once: tests and shots).
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Sections {
        let mut sections = Sections { client, live, page: PAGE, older: false, revisions: HashMap::new(), heard: false, failure: None, _follow: None, tasks: Vec::new() };
        sections.read(cx);
        sections
    }

    /// Follows the page (`live`; else reads it at once).
    fn read(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        if self.live {
            let follow = client.follow_settings_page(self.page);
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if this.update(cx, |this, cx| this.take(update, cx)).is_err() {
                        break;
                    }
                }
            });
            self._follow = Some((follow, task));
        } else {
            let read = client.settings_page(self.page);
            self.take_now(read.map_or_else(Followed::Failed, Followed::Now), cx);
            self.read_older(cx);
        }
    }

    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// An older box has no Activity Card page: its Conversations page then.
    fn read_older(&mut self, cx: &mut Context<Self>) {
        if self.page == PAGE && self.older {
            self.page = OLDER_PAGE;
            self.read(cx);
        }
    }

    /// Whether the card shows `section`.
    pub fn shows(&self, section: Section, cx: &App) -> bool {
        shown(section, cx)
    }

    /// Its box keeps the choice (else it holds only while the app runs).
    pub fn kept(&self) -> bool {
        !self.heard || !self.revisions.is_empty()
    }

    pub fn heard(&self) -> bool {
        self.heard
    }

    fn take(&mut self, update: Followed<Page>, cx: &mut Context<Self>) {
        self.take_now(update, cx);
        self.read_older(cx);
        cx.notify();
    }

    fn take_now(&mut self, update: Followed<Page>, cx: &mut App) {
        self.heard = true;
        let page = match update {
            Followed::Now(page) => page,
            Followed::Failed(kuvo_box::Error::Refused(refusal)) if refusal.status == 404 => {
                self.older = true;
                return;
            }
            Followed::Failed(_) => return,
        };
        self.revisions.clear();
        let heard = &mut cx.default_global::<Heard>().0;
        for section in Section::ALL {
            if let Some(row) = page.row(&section.row()) {
                heard.insert(section, row.is_on());
                self.revisions.insert(section, row.revision.clone());
            }
        }
    }

    /// Shows or hides `section`: at once here, then kept by its box (where it keeps them).
    pub fn set(&mut self, section: Section, on: bool, cx: &mut Context<Self>) {
        cx.default_global::<Heard>().0.insert(section, on);
        self.failure = None;
        cx.notify();
        let Some(was) = self.revisions.get(&section).cloned() else { return };
        let client = self.client.clone();
        let page = self.page;
        let work = move || client.change_setting_at(page, &section.row(), &was, Value::Bool(on));
        let then = move |this: &mut Sections, result: kuvo_box::Result<Changed>, cx: &mut Context<Self>| {
            match result {
                Ok(Changed::Done(page)) => this.take_now(Followed::Now(page), cx),
                // (Changed meanwhile, from Settings or another app: what's there now is drawn.)
                Ok(Changed::Stale { page, .. }) => this.take_now(Followed::Now(page), cx),
                Err(error) => {
                    // (Back as it was: the card shows what its box keeps.)
                    this.failure = Some(format!("It wasn’t kept: {}", kuvo_box::accounts::said(&error)));
                    cx.default_global::<Heard>().0.insert(section, !on);
                }
            }
            cx.notify();
        };
        if self.live {
            let task = cx.background_executor().spawn(async move { work() });
            self.tasks.retain(|task| !task.is_ready());
            self.tasks.push(cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| then(this, result, cx)).ok();
            }));
        } else {
            let result = work();
            then(self, result, cx);
        }
    }
}
