//! The Help menu and What's New.

use super::*;
use kuvo_ui::{Button, Toast};

// MARK: Help

impl Workspace {
    /// What the Help menu shows, once the box has said.
    pub fn help(&self) -> Option<&kuvo_box::help::Help> {
        self.help.as_ref()
    }

    /// Asks the box what Help shows, each time it's reached: it may be another version by then. A
    /// box that can't say yet (or has no Help, an older one) is asked again.
    pub(super) fn ask_help(&mut self, cx: &mut Context<Self>) {
        if self.help_read == HelpRead::No {
            self.read_help(cx);
        }
    }

    /// The box isn't there now: what it says is asked again once it is.
    pub(super) fn help_left(&mut self) {
        if self.help_read == HelpRead::Yes {
            self.help_read = HelpRead::No;
        }
    }

    /// The box is another version than before: Help again, as it says it now.
    pub fn help_again(&mut self, cx: &mut Context<Self>) {
        self.help_left();
        self.ask_help(cx);
    }

    /// The app's shortcuts over the window: all of them, or what `query` finds.
    pub fn show_shortcuts(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = cx.new(|cx| crate::shortcuts_sheet::ShortcutsSheet::new(query, cx));
        let closed = cx.subscribe_in(&sheet, window, |this, _, _: &crate::shortcuts_sheet::Closed, window, cx| {
            this.shortcuts = None;
            window.focus(&this.focus, cx);
            cx.notify();
        });
        self.shortcuts = Some((sheet, closed));
        cx.notify();
    }

    /// The shortcuts over the window, while they show.
    pub fn shortcuts(&self) -> Option<&Entity<crate::shortcuts_sheet::ShortcutsSheet>> {
        self.shortcuts.as_ref().map(|(sheet, _)| sheet)
    }

    fn read_help(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        if !self.live {
            let said = client.help(crate::updates::version());
            self.take_help(said, cx);
            return;
        }
        self.help_read = HelpRead::Asking;
        self.tasks.push(cx.spawn(async move |this, cx| {
            let said = cx.background_executor().spawn(async move { client.help(crate::updates::version()) }).await;
            this.update(cx, |this, cx| this.take_help(said, cx)).ok();
        }));
    }

    fn take_help(&mut self, said: kuvo_box::Result<kuvo_box::help::Help>, cx: &mut Context<Self>) {
        match said {
            Ok(help) => {
                self.news.due = help.news.due.is_some();
                self.news.at_start = self.help.is_none();
                self.help = Some(help);
                self.help_read = HelpRead::Yes;
            }
            Err(error) => {
                self.help_read = HelpRead::No;
                kuvo_box::link::log::note(format!("Help isn't available yet: {error}"));
            }
        }
        cx.notify();
    }

    /// Whether Help is being read (What's New may come with it).
    pub fn reading_help(&self) -> bool {
        self.help_read == HelpRead::Asking
    }

    // MARK: What's New

    /// Whether What's New has the person's eye, or is about to (the first-launch usage note waits
    /// for it).
    pub fn whats_new_shown(&self) -> bool {
        self.area == Area::WhatsNew || (self.news.due && self.on_this_computer()) || self.news.asking || self.news.note.is_some()
    }

    /// Help › What's New, or its note's Show.
    pub fn show_whats_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_area(Area::WhatsNew, window, cx);
        self.news.note = None;
        // (Read here, it's no longer due; and it says how your computers stand now.)
        if self.news.due && self.on_this_computer() {
            self.claim_news(false, window, cx);
        } else {
            self.help_again(cx);
        }
    }

    /// Whether this is the computer the app runs on: another one's news is told on it.
    fn on_this_computer(&self) -> bool {
        self.place_key.as_deref().is_none_or(|key| key == crate::yours::NEAREST)
    }

    /// Whether to say what's new by itself now: due, and someone is there to see it, with the
    /// window as it was last time.
    pub(super) fn news_to_tell(&self, window: &Window) -> bool {
        self.news.due
            && !self.news.asking
            && self.on_this_computer()
            && matches!(self.welcome, Welcome::Known)
            && self.opening.is_none()
            && !self.is_restoring()
            && !self.chief_first
            && self.restoring.bot.is_none()
            && window.is_window_active()
    }

    pub(super) fn tell_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.news_to_tell(window) {
            self.claim_news(true, window, cx);
        }
    }

    /// Says what's due though the window may not be in front (shots).
    #[cfg(feature = "stand-in")]
    pub fn say_whats_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.help_again(cx);
        self.claim_news(true, window, cx);
    }

    /// Takes what's due from the box, which gives it to one app only, and says it where `tell`.
    fn claim_news(&mut self, tell: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(version) = self.help.as_ref().map(|help| help.version.clone()) else { return };
        self.news.asking = true;
        let client = self.client.clone();
        let claim = move || client.help_seen(&version, crate::updates::version());
        if !self.live {
            let said = claim();
            return self.news_claimed(said, tell, window, cx);
        }
        self.tasks.push(cx.spawn_in(window, async move |this, cx| {
            let said = cx.background_executor().spawn(async move { claim() }).await;
            this.update_in(cx, |this, window, cx| this.news_claimed(said, tell, window, cx)).ok();
        }));
    }

    fn news_claimed(&mut self, said: kuvo_box::Result<kuvo_box::help::Help>, tell: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.news.asking = false;
        self.news.due = false;
        cx.notify();
        let mut help = match said {
            Ok(help) => help,
            // (Still due: it's asked again once the box is reached again.)
            Err(error) => return kuvo_box::link::log::note(format!("What's New couldn't be marked shown: {error}")),
        };
        let due = help.news.due.take();
        self.help = Some(help);
        let Some(due) = due.filter(|_| tell && self.area != Area::WhatsNew) else { return };
        if due.page && self.news.at_start && !self.news.touched && self.history.len() <= 1 && !self.at_work(cx) {
            return self.show_area(Area::WhatsNew, window, cx);
        }
        let stays = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(kuvo_ui::TOAST_STAYS).await;
            this.update(cx, |this, cx| {
                this.news.note = None;
                cx.notify();
            })
            .ok();
        });
        self.news.note = Some((due.note.into(), stays));
    }

    /// Whether what's on screen is in the middle of something: a conversation at work or asking. A
    /// group chat doesn't say here, so it counts as one.
    fn at_work(&self, cx: &App) -> bool {
        let session = match self.area {
            Area::Sessions => self.opened(),
            Area::Bots if self.bot_chat().is_some() => self.bot_chat.as_ref().map(|chat| chat.session.as_str()),
            Area::Bots => {
                return self.area_view(Area::Bots).and_then(|view| view.read(cx).selected()).is_some_and(crate::group_chats::is_group_chat);
            }
            _ => None,
        };
        session.is_some_and(|session| {
            self.listing.facts(session).is_some_and(|facts| facts.is_running()) || self.listing.needs_you().iter().any(|each| each.session == session)
        })
    }

    /// The note, while it stays.
    pub(super) fn news_toast(&self, cx: &mut Context<Self>) -> Option<Toast> {
        let (words, _) = self.news.note.as_ref()?;
        let show = Button::new("whats-new-show", "Show").on_click(cx.listener(|this, _, window, cx| this.show_whats_new(window, cx)));
        Some(Toast::new("whats-new-note", words.clone()).action(show))
    }
}

/// Where reading Help stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HelpRead {
    #[default]
    No,
    Asking,
    Yes,
}

/// What's new, on its way to the person by itself.
#[derive(Default)]
pub(super) struct Telling {
    /// The box says it's due.
    due: bool,
    /// The box is being asked for it.
    asking: bool,
    /// The box said so as the app started, not later.
    at_start: bool,
    /// Something was pressed or typed since the app started: a page never comes over that.
    touched: bool,
    note: Option<(SharedString, Task<()>)>,
}

impl Telling {
    pub(super) fn touched(&mut self) {
        self.touched = true;
    }
}
