//! Your computers, what the box says of them, their updates and reachability.

use super::*;

impl Workspace {
    /// The computer as a question names it: "this Mac" or "this PC" (as its box words it) for
    /// this computer's own, or its name.
    pub(super) fn computer_asked(&self) -> SharedString {
        crate::launch::in_words(&self.box_name()).into()
    }

    /// The box's name as the sidebar's foot says it: "This Mac", "This PC" (as its box words it)
    /// for this computer's own, another's name.
    pub fn box_name(&self) -> SharedString {
        match &self.info {
            Some(info) if !self.client.here() => info.name.clone().into(),
            Some(info) => info.this_title().into(),
            None => crate::launch::HERE.into(),
        }
    }

    /// The gate supplies the held fact; this window supplies the computer and update path.
    pub fn held_notice(&self) -> Option<(String, String)> {
        self.held_update().map(|held| (held.title, held.detail))
    }

    /// What the update chip says while the box this window shows waits for its update: none while
    /// it doesn't. Its card always offers what brings it up to date from here, where anything can.
    pub fn held_update(&self) -> Option<HeldUpdate> {
        let held = self.client.gate().is_held();
        if !held && !self.info.as_ref().is_some_and(|info| info.compatibility.is_older()) {
            return None;
        }
        if held {
            return Some(self.listed_update().unwrap_or_else(|| self.held_fallback()));
        }
        // Only behind: it's in use, so never said to wait; and with nothing to press from here,
        // nothing's said at all.
        self.listed_update().filter(|update| update.action.is_some() || update.updating)
    }

    /// The computer this window shows, as your computers' list has it.
    fn shown_listed(&self) -> Option<&kuvo_box::boxes::Row> {
        self.switching.as_ref().and_then(|switching| switching.shown.as_deref().and_then(|shown| switching.rows.iter().find(|row| row.key() == shown)))
    }

    /// What brings the computer this window shows up to date, in the words of the box that lists
    /// your computers (its row's `update`): none where it says nothing.
    fn listed_update(&self) -> Option<HeldUpdate> {
        self.shown_listed().and_then(Self::offer_for)
    }

    /// What's said of a held computer whose list says nothing of its update: that it's older.
    fn held_fallback(&self) -> HeldUpdate {
        let name = self.info.as_ref().map(|_| self.box_name().to_string());
        let (title, detail) = held_words(name.as_deref(), self.client.here());
        HeldUpdate { key: self.shown_listed().map(|row| row.key().to_owned()), title, detail, updating: false, attention: false, action: None, does: None, own: self.client.here() }
    }

    /// The update offer from the box that lists this computer.
    pub fn update_offer(&self, key: &str) -> Option<HeldUpdate> {
        let row = self.switching.as_ref()?.rows.iter().find(|row| row.key() == key && !row.computer.here)?;
        Self::offer_for(row)
    }

    fn offer_for(row: &kuvo_box::boxes::Row) -> Option<HeldUpdate> {
        let update = row.computer.update.as_ref()?;
        let action = row.computer.update_action();
        let does = action.and_then(|action| match action.id.as_str() {
            "update-here" => Some(UpdateDoes::Here),
            "add" => Some(UpdateDoes::AddMachine),
            _ => None,
        });
        Some(HeldUpdate {
            key: Some(row.key().to_owned()),
            title: update.title.clone(),
            detail: update.detail.clone(),
            updating: update.is_updating(),
            attention: update.state == "failed" || update.long,
            // (An older box's offer this app can't do isn't drawn.)
            action: action.filter(|_| does.is_some()).cloned(),
            does,
            own: row.computer.here,
        })
    }

    /// The shown computer's offer, or the lister's own update.
    pub fn update_chip(&self) -> Option<HeldUpdate> {
        self.held_update().or_else(|| {
            self.switching.as_ref()?.rows.iter().find(|row| row.computer.here).and_then(Self::offer_for)
        })
    }

    /// Hands the Computers area what brings each of your other computers up to date from here
    /// (`update_offer`), and the box that does it.
    pub(super) fn sync_offers(&self, cx: &mut Context<Self>) {
        let Some(page) = self.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned()) else { return };
        let offers: HashMap<String, HeldUpdate> = self
            .switching
            .iter()
            .flat_map(|switching| switching.rows.iter())
            .filter_map(|row| self.update_offer(row.key()).map(|offer| (row.key().to_owned(), offer)))
            .collect();
        let lister = self.lister.clone();
        let rows = self.switching.iter().flat_map(|switching| &switching.rows)
            .filter(|row| row.computer.fleet_update.is_some())
            .map(|row| (row.key().to_owned(), row.computer.clone()))
            .collect();
        page.update(cx, |page, cx| {
            page.set_offers(offers, lister, cx);
            page.set_fleet(rows, cx);
        });
    }

    /// Shows a computer in Settings: its Overview, or (none) Add a Computer.
    pub fn show_computer(&mut self, key: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.area_view(Area::Settings).cloned() {
            let place = match key { None => "add".into(), Some("") => "this".into(), Some(key) => format!("computer:{key}") };
            view.update(cx, |view, cx| view.select(Some(place), cx));
        }
        self.show_area(Area::Settings, window, cx);
    }

    /// The box that lists your computers, which Update Now asks.
    pub fn set_lister(&mut self, lister: Option<BoxClient>) {
        self.lister = lister;
    }

    /// The update summary supplied by the box that lists your computers.
    pub fn fleet(&self) -> Option<&kuvo_box::areas::FleetUpdateSummary> {
        self.switching.as_ref()?.fleet.as_ref()
    }

    /// The setup's update, while the title bar shows it (`fleet::header_shown`).
    pub fn fleet_header(&self) -> Option<&kuvo_box::areas::FleetUpdateSummary> {
        self.fleet().filter(|summary| crate::fleet::header_shown(Some(summary)) || summary.phase.is_some())
    }

    /// Each of your computers and how its update stands, in the list's order.
    pub fn fleet_rows(&self) -> Vec<FleetRow> {
        let Some(switching) = &self.switching else { return Vec::new() };
        switching.rows.iter().filter_map(|row| {
            let standing = crate::fleet::standing(&row.computer)?;
            Some(FleetRow { key: row.key().to_owned(), name: row.computer.name.clone(), standing })
        }).collect()
    }

    pub fn fleet_card_open(&self) -> bool {
        self.fleet_card.open
    }

    /// The computer Update Now was asked of, while it's on its way.
    pub fn fleet_retrying(&self) -> Option<&str> {
        self.fleet_card.retrying.as_deref()
    }

    pub fn fleet_checking(&self) -> bool {
        self.fleet_card.checking
    }

    pub fn fleet_error(&self) -> Option<&str> {
        self.fleet_card.error.as_deref()
    }

    /// Opens the update notifier's card, or closes it.
    pub fn toggle_fleet_card(&mut self, cx: &mut Context<Self>) {
        if self.fleet_card.open {
            return self.close_fleet_card(cx);
        }
        self.update_reads.ask_again();
        if let Some(updates) = crate::updates::Updates::get(cx) {
            updates.update(cx, |updates, cx| updates.ask(cx));
        }
        self.fleet_card = FleetCard { open: true, ..FleetCard::default() };
        cx.notify();
    }

    /// Closes the update notifier's card (not while what it asked is on its way).
    pub fn close_fleet_card(&mut self, cx: &mut Context<Self>) {
        if self.fleet_card.retrying.is_some() {
            return;
        }
        self.fleet_card = FleetCard::default();
        cx.notify();
    }

    /// Try Again from the notifier asks the box that lists your computers, naming this one (`POST
    /// kuvo/update/retry {key}`), which passes it on; a refusal (it can't retry now, the release
    /// changed, it can't be reached) is said in the box's words.
    pub fn fleet_retry(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.fleet_card.retrying.is_some() {
            return;
        }
        let Some(row) = self.fleet_rows().into_iter().find(|row| row.key == key) else { return };
        let Some(lister) = self.lister.clone() else {
            self.fleet_card.error = Some("Your computers’ list isn’t reachable right now. Try again in a moment.".into());
            return cx.notify();
        };
        let (asked, target, sha256) = (row.key.clone(), row.standing.target.clone(), row.standing.target_sha256.clone());
        let work = move || lister.retry_fleet_release(&asked, &target, sha256.as_deref()).map(|_| ());
        self.fleet_card.retrying = Some(key.to_owned());
        self.fleet_card.error = None;
        self.fleet_run(work, cx);
    }

    fn fleet_run(&mut self, work: impl FnOnce() -> kuvo_box::Result<()> + Send + 'static, cx: &mut Context<Self>) {
        let done = |this: &mut Workspace, result: kuvo_box::Result<()>, cx: &mut Context<Workspace>| {
            this.fleet_card.retrying = None;
            match result {
                Ok(()) => {
                    cx.emit(Switch::ReadList);
                }
                Err(error) => this.fleet_card.error = Some(kuvo_box::accounts::said(&error)),
            }
            cx.notify();
        };
        if !self.live {
            let result = work();
            return done(self, result, cx);
        }
        cx.notify();
        self.fleet_card._task = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
        }));
    }

    /// Open Computers, from the notifier's card: all your computers, or one (`key`) whose page
    /// says what brings it up.
    pub fn fleet_open_computers(&mut self, key: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.fleet_card.retrying.is_some() {
            return;
        }
        self.close_fleet_card(cx);
        if let Some(key) = key {
            return self.show_computer(Some(key), window, cx);
        }
        if let Some(view) = self.area_view(Area::Settings).cloned() {
            view.update(cx, |view, cx| view.select(Some("this".into()), cx));
        }
        self.show_area(Area::Settings, window, cx);
    }

    pub fn notifications_open(&self) -> bool {
        self.notifications_open
    }

    /// Opens the title bar's notifications, or closes them.
    pub fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        if self.notifications_open {
            return self.close_notifications(cx);
        }
        self.notifications_open = true;
        // (What the box keeps in the bell is seen once it's opened: the dot goes, the rows stay.)
        if let Some(notifier) = cx.try_global::<crate::notifications::Shared>().map(|shared| shared.0.clone()) {
            notifier.update(cx, |notifier, cx| notifier.seen(cx));
        }
        cx.notify();
    }

    /// Closes the title bar's card that's open (notifications, the update's, the setup's): whether
    /// one was.
    pub(super) fn close_title_card(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.notifications_open || self.update_card.open || self.fleet_card.open;
        self.close_notifications(cx);
        self.close_update_card(cx);
        self.close_fleet_card(cx);
        open
    }

    /// Closes the notifications: what was only news has now been seen, and goes.
    pub fn close_notifications(&mut self, cx: &mut Context<Self>) {
        if !self.notifications_open {
            return;
        }
        self.notifications_open = false;
        self.moves.update(cx, |moves, cx| moves.seen(cx));
        if let Some(notifier) = cx.try_global::<crate::notifications::Shared>().map(|shared| shared.0.clone()) {
            notifier.update(cx, |notifier, cx| notifier.seen(cx));
        }
        cx.notify();
    }

    pub fn update_card_open(&self) -> bool {
        self.update_card.open
    }

    pub fn update_card_confirming(&self) -> bool {
        self.update_card.confirming
    }

    pub fn update_card_sending(&self) -> bool {
        self.update_card.sending
    }

    pub fn update_card_error(&self) -> Option<&str> {
        self.update_card.error.as_deref()
    }

    /// Opens the update chip's card, or closes it.
    pub fn toggle_update_card(&mut self, cx: &mut Context<Self>) {
        if self.update_card.open {
            return self.close_update_card(cx);
        }
        self.update_card = UpdateCard { open: true, ..UpdateCard::default() };
        // The card shows Update Now (`update_now_shown`), where its computer offers it from here.
        if self.update_chip().is_some_and(|held| held.action.as_ref().is_some_and(|action| action.why.is_none())) {
            crate::usage_note::tell("update_now_shown", serde_json::json!({}), cx);
        }
        cx.notify();
    }

    /// Closes the update chip's card (not while what it asked is on its way).
    pub fn close_update_card(&mut self, cx: &mut Context<Self>) {
        if self.update_card.sending {
            return;
        }
        self.update_card = UpdateCard::default();
        cx.notify();
    }

    /// Ask the listing Box to run its update action after any required confirmation.
    /// An older box's offer to set one up opens Add a Computer.
    pub fn update_now(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        if self.update_card.sending {
            return;
        }
        let Some(held) = self.update_chip() else { return self.close_update_card(cx) };
        let (Some(does), Some(action)) = (held.does, held.action) else { return };
        if action.why.is_some() {
            return;
        }
        if action.confirm.is_some() && !confirmed {
            self.update_card.confirming = true;
            self.update_card.error = None;
            return cx.notify();
        }
        let work: Asked = match does {
            UpdateDoes::AddMachine => {
                self.update_card = UpdateCard::default();
                cx.emit(Switch::ShowComputer(None));
                return cx.notify();
            }
            UpdateDoes::Here => Box::new(|lister| lister.update_here()),
        };
        let Some(lister) = self.lister.clone() else {
            self.update_card.error = Some("Your computers’ list isn’t reachable right now. Try again in a moment.".into());
            return cx.notify();
        };
        let done = move |this: &mut Workspace, result: kuvo_box::Result<()>, cx: &mut Context<Workspace>| {
            this.update_card.sending = false;
            match result {
                Ok(()) => {
                    this.update_card = UpdateCard::default();
                    cx.emit(Switch::ReadList);
                }
                Err(error) => {
                    this.update_card.confirming = false;
                    this.update_card.error = Some(kuvo_box::accounts::said(&error));
                }
            }
            cx.notify();
        };
        self.update_card.sending = true;
        self.update_card.error = None;
        if !self.live {
            let result = work(&lister);
            return done(self, result, cx);
        }
        cx.notify();
        self.update_card._task = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work(&lister) }).await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
        }));
    }

    /// Whether the current area has answered independently of the workspace's connection probe.
    fn area_reached(&self, cx: &App) -> bool {
        let reachability = match self.area {
            Area::Bots | Area::Queue => self.area_view(self.area)
                .map_or(Reachability::Unanswered, |view| view.read(cx).reachability()),
            Area::Insights => self.insights.read(cx).reachability(),
            Area::Library => self.library.read(cx).reachability(),
            Area::Marketplace => self.marketplace.read(cx).reachability(),
            _ => Reachability::Unanswered,
        };
        reachability == Reachability::Reached
    }

    /// What the window shows in place of its areas while the computer it shows can't be used: its
    /// Kuvo is older than this app (with what brings it up, as the update chip offers it), or it
    /// can't be reached (Try Again). With another of your computers that works, to switch to.
    /// None while it can be used.
    pub fn blocked(&self, cx: &App) -> Option<crate::blocked::Blocked> {
        use crate::blocked::{Blocked, BlockedDo, unreached_words};
        let name = self.info.as_ref().map(|_| self.box_name().to_string()).or_else(|| self.shown_row().map(|row| row.computer.name.clone())).unwrap_or_else(|| "this computer".into());
        let error = self.update_card.error.clone();
        // (Only a computer this app can't speak to at all: one that's only behind is used as it is,
        // its update offered in the title bar's chip.)
        let (kind, title, detail, busy, attention, action) = if let Some(held) = self.held_update().filter(|_| self.client.gate().is_held()) {
            let action = held.action.as_ref().filter(|action| action.why.is_none() && held.does.is_some()).map(|action| (action.label.clone(), BlockedDo::Update));
            // (Why it can't be used first, then how its update stands, where the box says more.)
            let (older, _) = held_words(Some(&name), self.client.here());
            let (title, detail) = if held.title == older || held.own {
                (held.title, held.detail)
            } else {
                let line = if held.title.ends_with(['.', '…']) { held.title } else { format!("{}.", held.title) };
                (older, if held.detail.is_empty() { line } else { format!("{line} {}", held.detail) })
            };
            ("held", title, detail, held.updating || self.update_card.sending, held.attention, action)
        } else if matches!(self.box_state, BoxState::Unreachable(_))
            && !self.client.here()
            && !self.area_reached(cx)
        {
            // (Another of your computers: this Mac's own box not answering is the launch's to say.)
            // (In the box's words where the list says why it's away; never the error's own.)
            let away = self.shown_row().and_then(|row| row.computer.notice.clone());
            let (title, detail) = away.map(|notice| (notice.title, notice.detail)).unwrap_or_else(|| unreached_words(&name));
            ("unreached", title, detail, false, true, Some(("Try Again".to_owned(), BlockedDo::TryAgain)))
        } else if let Some((feature, page, shows)) = self.area_feature()
            && self.info.as_ref().is_some_and(|info| info.compatibility.is_behind())
            && !self.client.drawn_gate().has(feature)
        {
            let computer = crate::launch::in_words(&name);
            let title = format!("Kuvo on {computer} needs to update to show {page}");
            let fallback_detail = format!("It updates by itself, then shows {shows} here.");
            let (detail, busy, attention, action) = if let Some(update) = self.listed_update() {
                let action = update.action.as_ref().filter(|action| action.why.is_none() && update.does.is_some()).map(|action| (action.label.clone(), BlockedDo::Update));
                let detail = if update.detail.is_empty() { fallback_detail } else { update.detail };
                (detail, update.updating || self.update_card.sending, update.attention, action)
            } else {
                (fallback_detail, self.update_card.sending, false, None)
            };
            ("held", title, detail, busy, attention, action)
        } else if self.box_state == BoxState::Connecting && self.reaching_again && !self.client.here() {
            let (title, _) = unreached_words(&name);
            ("unreached", title, format!("Reaching {name}…"), true, false, None)
        } else {
            return None;
        };
        // (One window shows all your computers: there's no other to switch it to.)
        let switch_to = None;
        Some(Blocked { kind, title, detail, busy, attention, action, switch_to, error })
    }

    /// The bots the Library's sidebar lists: this computer's and your others', as the Bots list has them.
    pub(super) fn library_bots(&self, cx: &App) -> Vec<crate::library::LibraryBot> {
        let Some(view) = self.area_view(Area::Bots) else { return Vec::new() };
        let Reading::Ready(bots) = view.read(cx).bots() else { return Vec::new() };
        let here = bots.bots.iter().map(|bot| crate::library::LibraryBot { id: bot.id.clone(), name: bot.name.clone(), look: bot.look.clone() });
        let elsewhere = bots.elsewhere.iter().filter_map(|bot| {
            Some(crate::library::LibraryBot { id: bot.id.clone(), name: bot.name.clone()?, look: bot.look.clone().unwrap_or_else(crate::areas::unknown_bot_look) })
        });
        here.chain(elsewhere).collect()
    }

    /// The feature an area's page needs of a box, its name and what it shows (for "needs to update").
    fn area_feature(&self) -> Option<(&'static str, &'static str, &'static str)> {
        match self.area {
            Area::Insights => Some(("usage.insights", "Insights", "usage and cost insights")),
            _ => None,
        }
    }

    /// The computer this window shows, as your computers' list has it.
    fn shown_row(&self) -> Option<&kuvo_box::boxes::Row> {
        let switching = self.switching.as_ref()?;
        let shown = switching.shown.as_deref()?;
        switching.rows.iter().find(|row| row.key() == shown)
    }

    /// Update Now from the window's "can't be used" view: as the update chip does it, its card
    /// open for what it asks first.
    pub fn blocked_update(&mut self, cx: &mut Context<Self>) {
        if !self.update_card.open {
            self.update_card = UpdateCard { open: true, ..UpdateCard::default() };
        }
        self.update_now(false, cx);
    }

    /// Reaches the box this window shows again (it couldn't be reached): asked once more, as at the
    /// window's start.
    pub fn reach_again(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.reach_again_now(cx);
    }

    pub(super) fn reach_again_now(&mut self, cx: &mut Context<Self>) {
        self.box_state = BoxState::Connecting;
        self.update_reads.forget_requests();
        self.reaching_again = true;
        cx.notify();
        let client = self.client.clone();
        if !self.live {
            let result = client.connect();
            self.reaching_again = false;
            return self.connected(result, cx);
        }
        let task = cx.background_executor().spawn(async move { client.connect() });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.reaching_again = false;
                this.connected(result, cx);
            })
            .ok();
        }));
    }

    /// Reads `kuvo/info` again, quietly (the box changed under the window: updated, or started
    /// again): what it has now, its update chip with it.
    pub(super) fn read_info_again(&mut self, cx: &mut Context<Self>) {
        self.gate_seen = self.client.gate();
        let client = self.client.clone();
        if !self.live {
            let result = client.connect();
            return self.connected(result, cx);
        }
        let task = cx.background_executor().spawn(async move { client.connect() });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.connected(result, cx)).ok();
        }));
    }

    /// Shows another of your computers in this window, as the title bar's computer menu does.
    pub fn switch_to(&mut self, key: &str, cx: &mut Context<Self>) {
        cx.emit(Switch::To(key.to_owned()));
    }

    /// Asks the box for your computers (in the app, on another thread; in tests and shots, at once).
    pub(super) fn read_computers(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        if !self.live {
            let read = client.computers_snapshot();
            self.take_computers(read, cx);
            return;
        }
        self.computers_task = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.computers_snapshot() }).await;
            this.update(cx, |this, cx| this.take_computers(read, cx)).ok();
        }));
    }

    /// What the box said of your computers: kept, and handed to the Computers area.
    pub(super) fn take_computers(&mut self, read: kuvo_box::Result<kuvo_box::areas::Computers>, cx: &mut Context<Self>) {
        let reachability = Reachability::of(&read);
        // Machines still joining, beside them in the Computers area (kept while a read fails), and
        // what the box said with them: the setup's one update, its main, the quiet offer.
        let read = read.map(|said| {
            if let Some(view) = self.area_view(Area::Settings).cloned() {
                view.update(cx, |view, cx| {
                    view.set_joining(said.joining, cx);
                    view.set_said(said.setup_update, cx);
                });
            }
            self.erasing = !said.wipe_pending.is_empty();
            said.computers
        });
        if reachability == Reachability::Reached {
            self.computers_checked = Some(self.now());
        }
        let turned = self.computers_reachability != reachability;
        self.computers_reachability = reachability;
        let mut computers = areas::reading(read, &self.computers);
        // A failed read ends our view of a wake in progress. It says nothing
        // about a sandbox the last Computers answer confirmed was asleep.
        if reachability != Reachability::Reached && let Reading::Ready(rows) = &mut computers {
            for sandbox in rows.iter_mut().filter_map(|row| row.sandbox.as_mut()) {
                if sandbox.bot_status.as_ref().is_some_and(|status| !status.asleep) {
                    sandbox.bot_status = None;
                }
            }
        }
        if self.computers != computers {
            self.computers = computers.clone();
            if reachability == Reachability::Reached {
                self.keep_settings_pages(cx);
            }
            // (Bots: a bot on a computer that's away is drawn offline.)
            for area in [Area::Settings, Area::Bots] {
                if let Some(view) = self.area_view(area).cloned() {
                    let computers = computers.clone();
                    view.update(cx, |view, cx| view.set_computers(computers, cx));
                }
            }
            self.name_computers_again(cx);
            // (A rented computer's ended plan is said over its conversations.)
            let rentals = self.rentals();
            for view in self.conversation().cloned().into_iter().chain(self.bot_chat().map(|(_, view)| view.clone())) {
                let rentals = rentals.clone();
                view.update(cx, |view, cx| view.set_rentals(rentals, cx));
            }
            cx.notify();
        }
        if turned {
            self.sync_unchecked(cx);
            cx.notify();
        }
    }

    /// What's kept here of your other computers' Settings: nothing of one that isn't yours any more,
    /// and of a sandbox that's awake and was never read here, its pages, once, so that they show
    /// while it sleeps. One that was read is asked nothing.
    fn keep_settings_pages(&mut self, cx: &mut Context<Self>) {
        let copies = crate::settings::copies::Copies::of(cx);
        let Reading::Ready(computers) = &self.computers else { return };
        if !copies.keeps() {
            return;
        }
        copies.keep_only(computers.iter().map(|computer| computer.key.as_str()));
        let awake = |computer: &&Computer| computer.sandbox.is_some() && !computer.here && computer.reach == "connected" && !computer.is_older();
        self.pages_asked.retain(|key| computers.iter().filter(awake).any(|computer| computer.key == *key));
        let new: Vec<(String, BoxClient)> = computers.iter().filter(awake)
            .filter(|computer| !self.pages_asked.contains(&computer.key) && !copies.has(&computer.key))
            .filter_map(|computer| Some((computer.key.clone(), self.client.computer(computer)?)))
            .collect();
        for (key, client) in new {
            self.pages_asked.insert(key.clone());
            let copies = copies.clone();
            crate::live::run(self, self.live, cx, move || copies.read_once(&key, &client), |_, _, _| {});
        }
    }

    /// Whether the kept list, and what was said with it, is what the box says now. While it isn't
    /// answering, they're only what it last said.
    pub fn computers_current(&self) -> bool {
        self.computers_reachability == Reachability::Reached
    }

    /// Follows how this computer's own Kuvo stands: its stop is said once, in the title bar's card.
    pub(crate) fn set_this_kuvo(&mut self, this_kuvo: Entity<ThisKuvo>, cx: &mut Context<Self>) {
        let stands = cx.observe(&this_kuvo, |this: &mut Workspace, _, cx| this.follow_this_kuvo(cx));
        let says = cx.subscribe(&this_kuvo, |this: &mut Workspace, _, event: &ThisKuvoEvent, cx| match event {
            ThisKuvoEvent::Stopped => {
                if !this.fleet_card.open {
                    this.close_title_card(cx);
                    this.fleet_card = FleetCard { open: true, ..FleetCard::default() };
                    cx.notify();
                }
            }
            ThisKuvoEvent::Back => {
                if matches!(this.box_state, BoxState::Unreachable(_)) {
                    this.reach_again_now(cx);
                }
                this.update_reads.ask_again();
                this.read_until_current(cx);
            }
            ThisKuvoEvent::Wiped => cx.emit(Switch::Reinstall),
        });
        self._this_kuvo = vec![stands, says];
        self.this_kuvo = Some(this_kuvo);
        self.follow_this_kuvo(cx);
    }

    /// Takes in how this computer's own Kuvo stands now.
    fn follow_this_kuvo(&mut self, cx: &mut Context<Self>) {
        // (Its process is gone: what it last said stopped being current now.)
        if self.kuvo_stands(cx) != Stands::Running && self.computers_current() {
            if self._computers_follow.is_some() {
                self.computers_checked = Some(self.now());
            }
            self.computers_reachability = Reachability::Unreachable;
        }
        self.sync_unchecked(cx);
        cx.notify();
    }

    /// How this computer's own Kuvo stands (running, where this app doesn't look after it).
    pub(crate) fn kuvo_stands(&self, cx: &App) -> Stands {
        self.this_kuvo.as_ref().map_or(Stands::Running, |this_kuvo| this_kuvo.read(cx).stands().clone())
    }

    /// Start Kuvo, or Try Again, from the title bar's card.
    pub(crate) fn start_this_kuvo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(this_kuvo) = self.this_kuvo.clone() {
            this_kuvo.update(cx, |this_kuvo, cx| this_kuvo.start(window, cx));
        }
    }

    /// Try Again where this computer's Kuvo gave no answer: every computer in the card is asked now.
    pub(crate) fn ask_updates_again(&mut self, cx: &mut Context<Self>) {
        self.update_reads.forget_requests();
        self.read_computers(cx);
        cx.notify();
    }

    /// Reads your computers again until the list is what the box says now.
    fn read_until_current(&mut self, cx: &mut Context<Self>) {
        self.read_computers(cx);
        if !self.live {
            return;
        }
        self._computers_again = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(crate::this_kuvo::LOOKS_EVERY).await;
                let again = this.update(cx, |this, cx| {
                    let again = !this.computers_current() && this.kuvo_stands(cx) == Stands::Running;
                    if again {
                        this.read_computers(cx);
                    }
                    again
                });
                if !again.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// Tells Settings while what it has of your computers is only what the box last said.
    pub(super) fn sync_unchecked(&self, cx: &mut Context<Self>) {
        let Some(view) = self.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned()) else { return };
        let listed = matches!(self.computers, Reading::Ready(_));
        let unchecked = (listed && !self.computers_current() && self.client.here()).then(|| Unchecked { stands: self.kuvo_stands(cx), checked: self.computers_checked });
        let this_kuvo = self.this_kuvo.clone();
        view.update(cx, |view, cx| view.set_unchecked(unchecked, this_kuvo, cx));
    }

    /// Your rented computers, by key, as the box lists them.
    pub(super) fn rentals(&self) -> Vec<(String, kuvo_box::plans::Rental)> {
        match &self.computers {
            Reading::Ready(computers) => computers.iter().filter_map(|computer| Some((computer.key.clone(), computer.sandbox.clone()?))).collect(),
            _ => Vec::new(),
        }
    }

    /// A place of your computers', in Settings: Plans (`plans`, `plans:<subscription>`), Add a
    /// Computer (`add`), or a computer's Overview (`this`, `computer:<key>`); or Plans paying to
    /// bring an ended sandbox back (`resubscribe:<sandbox>`), or that one's page with billing opening
    /// in the browser, where its last payment is due (`pay:<sandbox>`).
    pub fn show_in_computers(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.area_view(Area::Settings).cloned() {
            if let Some(sandbox) = key.strip_prefix("resubscribe:") {
                if let Some(page) = view.read(cx).computers_page().cloned() {
                    page.update(cx, |page, cx| page.resubscribe(sandbox.to_owned(), cx));
                }
                self.show_area(Area::Settings, window, cx);
                return;
            }
            if let Some(sandbox) = key.strip_prefix("pay:") {
                let computer = self.rentals().into_iter().find(|(_, rental)| rental.id == sandbox).map(|(key, _)| key);
                view.update(cx, |view, cx| {
                    let page = view.computers_page().cloned();
                    if let Some(place) = page.as_ref().zip(computer).map(|(page, computer)| page.read(cx).place_of(&computer)) {
                        view.select(Some(place), cx);
                    }
                    if let Some(page) = page {
                        page.update(cx, |page, cx| page.open_billing(sandbox.to_owned(), cx));
                    }
                });
                self.show_area(Area::Settings, window, cx);
                return;
            }
            // (Remove Kuvo or a sandbox's Cancel, asked from a computer's Advanced tab: its page,
            // what was asked open on it.)
            let asked = key.strip_prefix("remove:").map(|computer| (computer, false)).or_else(|| key.strip_prefix("cancel-sandbox:").map(|computer| (computer, true)));
            match asked {
                Some((computer, cancel)) => view.update(cx, |view, cx| {
                    let page = view.computers_page().cloned();
                    let place = page.as_ref().map(|page| page.read(cx).place_of(computer)).unwrap_or_else(|| format!("computer:{computer}"));
                    view.select(Some(place), cx);
                    if let Some(page) = page {
                        page.update(cx, |page, cx| if cancel { page.cancel_sandbox(computer, cx) } else { page.open_removal(computer, cx) });
                    }
                }),
                None => view.update(cx, |view, cx| view.select(Some(key.to_owned()), cx)),
            }
        }
        self.show_area(Area::Settings, window, cx);
    }
}
