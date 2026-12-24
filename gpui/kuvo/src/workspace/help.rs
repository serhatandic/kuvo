//! The Help menu and What's New.

use super::*;

// MARK: Help

impl Workspace {
    /// What the Help menu shows, once the box has said.
    pub fn help(&self) -> Option<&kuvo_box::help::Help> {
        self.help.as_ref()
    }

    pub fn help_menu(&self) -> &PopoverMenuHandle {
        &self.help_menu
    }

    /// The rail's Help: opens its menu, or closes it.
    pub fn toggle_help_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.help_menu.is_open() {
            self.help_menu.close(window, cx);
        } else {
            let menu = crate::help::menu(self.help.as_ref(), cx.entity().downgrade(), cx);
            self.help_menu.open(menu, window, cx);
        }
        cx.notify();
    }

    /// Asks the box what Help shows, once it's reached; What's New comes up by itself where the
    /// box says it's due (once after an update). A box that can't say yet (or has no Help, an
    /// older one) leaves the menu its own items until it's reached again.
    pub(super) fn ask_help(&mut self, cx: &mut Context<Self>) {
        if self.help.is_some() {
            return;
        }
        self.read_help(cx);
    }

    /// Once your computers are all on a new release, Help again, as this computer's box now says it
    /// (what was read is of the release before): its What's New is the update menu's. Asked once a
    /// release, so a box that still says another keeps what it said.
    pub(super) fn help_for_release(&mut self, cx: &mut Context<Self>) {
        let Some(summary) = self.fleet_header() else { return };
        if crate::fleet::setup_phase(summary) != Some(crate::fleet::SetupPhase::Done) {
            return;
        }
        let target = summary.target.clone();
        if self.help.as_ref().is_none_or(|help| help.news.version == target) || self.help_asked_for.as_deref() == Some(target.as_str()) {
            return;
        }
        self.help_asked_for = Some(target);
        self.read_help(cx);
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
        if self.help_asking {
            return;
        }
        let client = self.client.clone();
        if !self.live {
            let said = client.help();
            self.take_help(said, cx);
            return;
        }
        self.help_asking = true;
        self.tasks.push(cx.spawn(async move |this, cx| {
            let said = cx.background_executor().spawn(async move { client.help() }).await;
            this.update(cx, |this, cx| {
                this.help_asking = false;
                this.take_help(said, cx);
            })
            .ok();
        }));
    }

    fn take_help(&mut self, said: kuvo_box::Result<kuvo_box::help::Help>, cx: &mut Context<Self>) {
        match said {
            Ok(help) => {
                let due = help.news.show;
                self.help = Some(help);
                if due {
                    self.show_whats_new(cx);
                }
            }
            Err(error) => kuvo_box::link::log::note(format!("Help isn't available yet: {error}")),
        }
        cx.notify();
    }

    /// Whether What's New is over the window (the first-launch usage note waits for it).
    pub fn whats_new_shown(&self) -> bool {
        self.whats_new
    }

    /// Whether Help is being read (What's New may come with it).
    pub fn reading_help(&self) -> bool {
        self.help_asking
    }

    /// Shows What's New over the window, and tells the box it was shown for this version.
    pub fn show_whats_new(&mut self, cx: &mut Context<Self>) {
        let Some(help) = &self.help else { return };
        self.whats_new = true;
        self.focus_whats_new = true;
        if help.news.show {
            let (client, version) = (self.client.clone(), help.version.clone());
            let seen = cx.background_executor().spawn(async move { client.help_seen(&version) });
            self.tasks.push(cx.spawn(async move |this, cx| {
                let said = seen.await;
                this.update(cx, |this, cx| match said {
                    Ok(help) => {
                        this.help = Some(help);
                        cx.notify();
                    }
                    Err(error) => kuvo_box::link::log::note(format!("What's New couldn't be marked shown: {error}")),
                })
                .ok();
            }));
        }
        cx.notify();
    }

    pub fn close_whats_new(&mut self, cx: &mut Context<Self>) {
        self.whats_new = false;
        cx.notify();
    }
}
