//! Each row reads its own authenticated connection. Dropping a row drops
//! the task that can publish its reply, including on A → B → A.
use super::*;
use crate::fleet::{Line, Phase, Standing, Tone};
use kuvo_box::{
    areas::FleetUpdate,
    boxes::Reach,
    update_menu::{self, AppStep, Mark, OpenApp, Progress, Read, Request, Status},
};
use std::time::SystemTime;

#[derive(Default)]
pub(super) struct Checks {
    work: Option<String>,
    target: String,
    wake: u64,
    rows: HashMap<String, Check>,
    // Only for drawing. A new connection retires requests, never the steps already seen.
    progress: HashMap<String, Progress>,
    tick: Option<Task<()>>,
    last: Option<SystemTime>,
}

struct Check {
    generation: Option<u64>,
    reach: Reach,
    listed: Option<FleetUpdate>,
    read: Read,
    request: Request,
    task: Option<Task<()>>,
}

impl Check {
    /// Still being asked: what it shows meanwhile, if anything, is its last answer.
    fn waiting(&self) -> bool {
        self.task.is_some() || self.read == Read::Checking
    }

    /// How long its answer is used before it's asked again.
    fn lasts(&self, open: bool) -> Duration {
        match (open, self.read.looking()) {
            (true, true) => Duration::from_secs(2),
            (true, false) => Duration::from_secs(12),
            (false, _) => Duration::from_secs(30),
        }
    }
}

impl Checks {
    /// Older computers can name an updating conversation before there's a fleet
    /// summary. Stopping the reads mustn't restart that conversation's deadline.
    fn stop(&mut self) {
        if !self.target.is_empty() {
            let mut progress = std::mem::take(&mut self.progress);
            for step in progress.values_mut() {
                step.forget_release();
            }
            *self = Self { progress, ..Default::default() };
        }
    }

    pub(super) fn forget_requests(&mut self) {
        self.rows.clear();
    }

    /// Only a currently answering work computer can raise the target for Check Now.
    fn live_target(&self) -> &str {
        self.work.as_ref().and_then(|key| self.rows.get(key))
            .filter(|check| !check.waiting())
            .map_or(self.target.as_str(), |check| check.read.target(&self.target))
    }

    fn display_target(&self) -> &str {
        let Some(key) = &self.work else { return &self.target };
        match self.rows.get(key).map(|check| &check.read) {
            Some(read @ Read::Answer(_)) => read.target(&self.target),
            _ => self.progress.get(key).and_then(Progress::release)
                .filter(|v| update_menu::covers(v, &self.target)).unwrap_or(&self.target),
        }
    }

    /// Every computer is asked again now. Its last answer stands until it replies, so a mark
    /// doesn't come and go meanwhile.
    pub(super) fn ask_again(&mut self) {
        self.rows.retain(|_, check| check.read != Read::Checking);
        for check in self.rows.values_mut() {
            check.request = Request::at(SystemTime::UNIX_EPOCH);
            check.task = None;
        }
    }
}

fn read(client: BoxClient) -> Read {
    let start = client.transport().refresh();
    match client.get("kuvo/info") {
        Ok(receipt) if start == client.transport().refresh() => Read::Answer(receipt),
        _ => Read::Timeout,
    }
}

pub(crate) struct Menu {
    pub heading: update_menu::Heading,
    pub rows: Vec<FleetRow>,
    pub target: String,
    /// The computers that can be asked to look for an update now: on an older version, with
    /// nothing under way.
    pub can_check: Vec<String>,
    /// The open app's own update can be looked for now, and only that is left to say.
    pub can_check_app: bool,
    /// Its update is being looked for.
    pub app_looks: bool,
    /// This computer's own Kuvo, first in the card, where it stopped or doesn't answer.
    pub here: Option<HereSays>,
}

/// What the card says of this computer's own Kuvo before anything about updates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HereSays {
    /// It stopped, is being started, or couldn't start.
    Stands(Stands),
    /// It runs, and gave no answer in the time it has.
    NoAnswer,
}

/// This computer's row while its Kuvo stopped or doesn't answer.
pub(crate) const HERE_ROW: &str = "here";

impl Workspace {
    fn work_computer(&self, cx: &App) -> Option<String> {
        let switching = self.switching()?;
        let shown = || switching.shown.clone();
        if self.bot_chat().is_some() {
            return self.bot_chat.as_ref()?.computer.clone().or_else(shown);
        }
        if self.area == Area::Bots
            && let Some(page) = self
                .area_view(Area::Bots)
                .and_then(|view| view.read(cx).page())
            && let Some(key) = page.read(cx).new_bot_destination(cx)
        {
            return Some(key.to_owned());
        }
        if self.area == Area::Sessions {
            if self.restoring.session.is_some() {
                return None;
            }
            if let Some(session) = self.opened() {
                if self.listing.facts(session).is_none()
                    && !self.started_on.contains_key(session)
                    && !self.started.contains_key(session)
                {
                    return None;
                }
                return self
                    .listing
                    .computer_of(session)
                    .map(|on| on.id.clone())
                    .or_else(|| self.started_on.get(session).cloned())
                    .or_else(shown);
            }
            if let Some(key) = self.landing.read(cx).runs_on() {
                return Some(key.to_owned());
            }
        }
        self.update_sources.as_ref()?.nearest_key()
    }

    fn app_update(&self, cx: &App) -> crate::updates::Facts {
        crate::updates::Updates::get(cx)
            .map(|app| app.read(cx).standing())
            .unwrap_or_else(|| crate::updates::Facts::without(crate::updates::version(), ""))
    }

    pub(super) fn refresh_updates(&mut self, cx: &mut Context<Self>) {
        self.refresh_checks(cx);
        let now = self.now();
        let local = self.update_sources.as_ref().and_then(|b| b.nearest_key());
        let conversation = self.bot_chat().map(|(_, view)| view).or_else(|| self.conversation()).cloned();
        let copy = conversation.as_ref().map(|view| {
            let view = view.read(cx);
            (view.computer().or(local.as_deref()).map(str::to_owned), view.update_copy())
        });
        let unchecked = !self.computers_current();
        let local_state = self.kuvo_stands(cx);
        let active = matches!(self.fleet().and_then(|fleet| fleet.phase.as_deref()),
            Some("getting-ready" | "ready" | "switching"));
        let app = self.app_update(cx);
        let checks = &mut self.update_reads;
        let target = checks.display_target().to_owned();
        if let Some(list) = &self.switching {
            checks.progress.retain(|key, _| list.rows.iter().any(|row| row.key() == key));
            for row in &list.rows {
                let key = row.key();
                let here = local.as_deref() == Some(key);
                if here && !matches!(local_state, Stands::Running | Stands::Away)
                    || matches!(row.reach, Reach::NotPaired | Reach::Readd(_))
                    || row.computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.standby.is_some() || sandbox.banner.is_some())
                {
                    checks.progress.remove(key);
                    continue;
                }
                let listed = row.computer.fleet_update.as_ref().filter(|u| u.target == target);
                let read = checks.rows.get(key).map(|check| {
                    (&check.read, status(&check.read, &row.computer.name, &target, &app.version, listed, now))
                });
                let step = update_menu::ListedStep {
                    name: &row.computer.name,
                    target: &target,
                    active,
                    current: listed.and_then(|u| u.current.as_deref()),
                    phase: listed.and_then(|u| u.line.phase.as_deref()),
                    fill: listed.and_then(|u| u.line.fill).map(|n| n as f32 / 1000.),
                    failure: listed.filter(|u| matches!(u.state.as_str(), "failed" | "cannot")).and_then(|u| u.reason.as_deref()),
                    rolled_back: listed.is_some_and(|u| u.rolled_back_to.is_some()),
                };
                let copy = copy.as_ref().filter(|(on, _)| on.as_deref() == Some(key)).map(|(_, copy)| *copy).unwrap_or_default();
                let quiet = matches!(row.reach, Reach::Away(_)) || row.computer.reach == "away" || here && unchecked;
                checks.progress.entry(key.to_owned()).or_default().observe(read, step, copy, quiet, now);
            }
        }
        let here = local.as_ref().and_then(|key| checks.progress.get(key)).and_then(Progress::interruption);
        if let Some(bots) = self.area_view(Area::Bots).cloned() {
            bots.update(cx, |bots, _| bots.switching = here.is_some_and(|gap| gap.updating(now)));
        }
        if let Some(page) = self.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned()) {
            let switches = self.update_reads.progress.iter().filter_map(|(key, progress)| {
                progress.interruption()?.updating(now).then(|| key.clone())
            }).collect();
            page.update(cx, |page, cx| page.show_switches(switches, cx));
        }
        if let Some(view) = conversation {
            let key = view.read(cx).computer().or(local.as_deref());
            let switch = key.and_then(|key| {
                let gap = self.update_reads.progress.get(key)?.interruption()?;
                let row = self.switching.as_ref()?.rows.iter().find(|row| row.key() == key)?;
                Some((row.computer.name.clone(), gap))
            });
            let managed = key.is_some() && self.switching.is_some();
            view.update(cx, |view, cx| view.show_switch(switch, managed, cx));
        }
    }

    fn refresh_checks(&mut self, cx: &mut Context<Self>) {
        let Some(sources) = self.update_sources.as_ref() else {
            self.update_reads.stop();
            return;
        };
        let wake = sources.wake_count();
        let woke = self.update_reads.last.is_some_and(|t| {
            self.update_reads.wake != wake
                || t.elapsed().map_or(true, |d| d > Duration::from_secs(5))
        });
        if woke && let Some(group_chats) = self.area_view(Area::Bots).and_then(|view| view.read(cx).group_chats()).cloned() {
            group_chats.update(cx, |group_chats, cx| group_chats.woke(cx));
        }
        if woke && let Some(app) = crate::updates::Updates::get(cx) {
            app.update(cx, |app, cx| app.woke(cx));
        }
        let work = self.work_computer(cx);
        let app = self.app_update(cx);
        let summary = self.fleet_header();
        if summary.is_none() && app.ready.is_none() && app.back.is_none() {
            self.update_reads.stop();
            return;
        }
        let target = update_menu::target(
            summary.map_or(&app.version, |s| &s.target),
            &app.version,
            app.ready.as_deref(),
            app.back.as_ref().map(|(v, _)| v.as_str()),
        )
        .to_owned();
        let checks = &mut self.update_reads;
        if !checks.target.is_empty() && checks.target != target {
            checks.progress.clear();
        }
        if checks.work != work || checks.wake != wake || checks.target != target || woke {
            checks.rows.clear();
            checks.work = work;
            checks.target = target;
            checks.wake = wake;
        }
        checks.last = Some(SystemTime::now());
        if self.live && checks.tick.is_none() {
            checks.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    if this
                        .update(cx, |this, cx| {
                            let Some(sources) = &this.update_sources else {
                                return;
                            };
                            let checks = &this.update_reads;
                            let open = this.fleet_card.open;
                            if checks.last.is_some_and(|last| {
                                last.elapsed().map_or(true, |d| d > Duration::from_secs(5))
                            }) || checks.wake != sources.wake_count()
                                || checks.rows.iter().any(|(key, check)| {
                                    let expiry = if check.waiting() { Request::TIMEOUT } else { check.lasts(open) };
                                    check.request.age(SystemTime::now()) >= expiry
                                        || check.generation
                                            != sources
                                                .client(key)
                                                .map(|client| client.transport().known_generation())
                                })
                            {
                                cx.notify();
                            } else {
                                this.update_reads.last = Some(SystemTime::now());
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        let Some(list) = self.switching.as_ref() else {
            return;
        };
        checks
            .rows
            .retain(|k, _| list.rows.iter().any(|r| r.key() == k));
        for row in &list.rows {
            let key = row.key().to_owned();
            let listed = &row.computer.fleet_update;
            let asleep = row.computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.standby.is_some());
            let selected = checks.work.as_ref() == Some(&key);
            if !selected && !self.fleet_card.open {
                checks.rows.remove(&key);
                continue;
            }
            let client = sources.client(&key);
            let generation = client
                .as_ref()
                .map(|client| client.transport().known_generation());
            let mut last = None;
            if let Some(check) = checks.rows.get_mut(&key)
                && (check.read == Read::Asleep) == asleep
                && check.generation == generation
                && check.reach == row.reach
                && &check.listed == listed
            {
                let age = check.request.age(SystemTime::now());
                if check.waiting() {
                    if age < Request::TIMEOUT {
                        continue;
                    }
                    check.task = None;
                    check.read = Read::Timeout;
                }
                if age < check.lasts(self.fleet_card.open) {
                    continue;
                }
                last = matches!(check.read, Read::Answer(_)).then(|| check.read.clone());
            }
            let mut check = Check {
                generation,
                reach: row.reach.clone(),
                listed: listed.clone(),
                read: last.unwrap_or(Read::Checking),
                request: Request::at(SystemTime::now()),
                task: None,
            };
            if asleep {
                check.read = Read::Asleep;
            } else if matches!(row.reach, Reach::Away(_)) {
                check.read = Read::Offline;
            } else if let Some(client) = client {
                if self.live {
                    let id = key.clone();
                    let sent = check.request.clone();
                    check.task = Some(cx.spawn(async move |this, cx| {
                        let answer = cx
                            .background_executor()
                            .spawn(async move { read(client) })
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if let Some(check) = this.update_reads.rows.get_mut(&id)
                                && let Some(answer) =
                                    check.request.accept(&sent, answer, SystemTime::now())
                            {
                                check.read = answer;
                                check.task = None;
                                cx.notify();
                            }
                        });
                    }));
                } else {
                    check.read = read(client);
                }
            } else if row.computer.reach == "away" {
                check.read = Read::Offline;
            } else if row.reach != Reach::Connecting {
                check.read = Read::Timeout;
            }
            checks.rows.insert(key, check);
        }
    }

    /// The update card: your computers and their updates; or, where this computer's own Kuvo
    /// stopped or doesn't answer, that alone, whatever is being updated.
    pub(crate) fn updates_menu(&self, cx: &App) -> Option<Menu> {
        let menu = self.listed_updates(cx);
        let stands = self.kuvo_stands(cx);
        let local = self.update_sources.as_ref().and_then(|sources| sources.nearest_key());
        let others = self.switching().is_some_and(|list| list.rows.iter().any(|row| !row.computer.here));
        let (here, heading, row) = if let Some(words) = stands.words(others) {
            let (mark, tone, phase) = match stands {
                ref stands if stands.at_work() => (Mark::Switching, Tone::Working, Some(Phase::GettingReady(None))),
                _ => (Mark::Failed, Tone::Warning, None),
            };
            (HereSays::Stands(stands), update_menu::Heading { title: words.title, detail: words.detail, mark, of_app: false }, (tone, phase, words.row))
        } else {
            // A switch already has its own row, even if the computer stays away.
            // A confirmed stop or failure above still takes precedence.
            // (An app that waits to restart, or couldn't update, is still what's said first.)
            let Some(key) = local.filter(|key| self.update_reads.work.as_ref() == Some(key)) else {
                return menu;
            };
            if menu.as_ref().is_none_or(|menu| menu.heading.mark != Mark::Away) {
                return menu;
            }
            let read = self.update_reads.rows.get(&key).map(|check| &check.read);
            if let Some(gap) = self.update_reads.progress.get(&key).and_then(Progress::interruption) {
                // After a real timeout, keep the version and offer the same manual recheck.
                return menu.map(|mut menu| {
                    if !gap.updating(self.now()) && matches!(read, Some(Read::Timeout | Read::Checking | Read::Offline)) {
                        menu.here = Some(HereSays::NoAnswer);
                    }
                    menu
                });
            }
            if read != Some(&Read::Timeout) {
                return menu;
            }
            let heading = update_menu::Heading {
                title: format!("Kuvo on {} isn’t answering", crate::launch::HERE_IN_WORDS),
                detail: Some("It may be busy. Its version and updates can’t be checked until it answers.".into()),
                mark: Mark::Away,
                of_app: false,
            };
            (HereSays::NoAnswer, heading, (Tone::Off, Some(Phase::Off), "No answer"))
        };
        let (tone, phase, words) = row;
        let line = Line { tone, phase, words: words.into(), brief: words.into(), short: None };
        let first = FleetRow { key: HERE_ROW.into(), name: crate::launch::HERE.into(), standing: Standing { line, target: String::new(), target_sha256: None, can_update: false } };
        // Only the open app beside it: the others wait until the list of them is current. (Nor is the
        // app said to be up to date by it.)
        let facts = self.app_update(cx);
        let mut app = facts.open_app(Some(&facts.version)).status;
        if app.mark == Mark::Current {
            app.mark = Mark::Behind;
        }
        let rows = vec![first, menu_row("app", OpenApp::NAME.into(), &app, None)];
        Some(Menu { heading, rows, target: menu.map(|menu| menu.target).unwrap_or_default(), can_check: Vec::new(), can_check_app: false, app_looks: false, here: Some(here) })
    }

    fn listed_updates(&self, cx: &App) -> Option<Menu> {
        let list = self.switching()?;
        let checks = &self.update_reads;
        let target = checks.display_target().to_owned();
        let live_target = checks.live_target();
        if target.is_empty() {
            return None;
        }
        let facts = self.app_update(cx);
        let app = facts.open_app(Some(&target));
        let mut rows = vec![menu_row("app", OpenApp::NAME.into(), &app.status, None)];
        let mut can_check = Vec::new();
        let mut work = None;
        let local = self.update_sources.as_ref().and_then(|b| b.nearest_key());
        let mut computers = list.rows.iter().collect::<Vec<_>>();
        computers.sort_by_key(|r| {
            (
                local.as_deref() != Some(r.key()),
                self.update_reads.work.as_deref() != Some(r.key()),
            )
        });
        for row in computers {
            let key = row.key();
            let name = &row.computer.name;
            let selected = self.update_reads.work.as_deref() == Some(key);
            let read = self
                .update_reads
                .rows
                .get(key)
                .map(|r| &r.read)
                .unwrap_or(&Read::Checking);
            let update = row
                .computer
                .fleet_update
                .as_ref()
                .filter(|u| u.target == target);
            let shown = checks.progress.get(key).and_then(|p| p.showing(name, self.now()))
                .unwrap_or_else(|| status(read, name, &target, &facts.version, update, self.now()));
            // Only the current connection can offer an action, never a retained explanation.
            let fresh = matches!(shown.mark, Mark::Behind | Mark::Failed)
                && matches!(read, Read::Answer(_)) && checks.rows.get(key).is_some_and(|r| !r.waiting())
                && status(read, name, live_target, &facts.version, update.filter(|u| u.target == live_target), self.now()).mark == shown.mark;
            if fresh && shown.mark == Mark::Behind && !read.looking() {
                can_check.push(key.to_owned());
            }
            if selected {
                work = Some((name.as_str(), shown.clone()));
            }
            let label = if local.as_deref() == Some(key) {
                format!("{name} (this computer)")
            } else if selected
                && (self.bot_chat().is_some()
                    || self.area == Area::Sessions && self.opened().is_some())
            {
                format!("{name} (this conversation)")
            } else if selected {
                format!("{name} (Runs on)")
            } else {
                name.clone()
            };
            rows.push(menu_row(key, label, &shown, update.filter(|u| fresh && u.target == live_target)));
        }
        let heading = update_menu::heading(&target, &app, work.as_ref().map(|(n, s)| (*n, s)));
        Some(Menu {
            can_check_app: heading.of_app && app.can_check,
            app_looks: heading.of_app && app.status.mark == Mark::Behind && facts.step == AppStep::Looking,
            heading,
            rows,
            target,
            can_check,
            here: None,
        })
    }

    /// The update card's title.
    pub fn update_title(&self, cx: &App) -> Option<String> {
        self.updates_menu(cx).map(|menu| menu.heading.title)
    }

    /// Check Now, from the update's card: each computer in it that's on an older version with
    /// nothing under way looks for an update itself (`kuvo/update`), as its own Settings asks it, and the
    /// open app's own is looked for where only that is left.
    pub(crate) fn fleet_check_now(&mut self, cx: &mut Context<Self>) {
        if self.fleet_card.checking || self.fleet_card.retrying.is_some() {
            return;
        }
        let Some(menu) = self.updates_menu(cx) else { return };
        // (Where its computer's Kuvo updates the app, one look there is for both.)
        let here = self.update_sources.as_ref().and_then(|sources| sources.nearest_key());
        let both = self.app_update(cx).automatic && here.is_some_and(|here| menu.can_check.contains(&here));
        if menu.can_check_app && !both && let Some(app) = crate::updates::Updates::get(cx) {
            app.update(cx, |app, cx| app.check(cx));
        }
        if menu.can_check.is_empty() {
            return;
        }
        let (Some(sources), Some(list)) = (self.update_sources.as_ref(), self.switching.as_ref()) else { return };
        let asked: Vec<(String, BoxClient)> = menu.can_check.iter().filter_map(|key| {
            let row = list.rows.iter().find(|row| row.key() == key)?;
            Some((row.computer.name.clone(), sources.client(key)?))
        }).collect();
        self.fleet_card.error = None;
        let work = move || {
            // (Side by side: a slow one doesn't hold up the others.)
            let asks: Vec<_> = asked.into_iter().map(|(name, client)| std::thread::spawn(move || {
                client.update_here().err().map(|error| format!("{name}: {}", kuvo_box::accounts::said(&error)))
            })).collect();
            asks.into_iter().filter_map(|ask| ask.join().ok().flatten()).next()
        };
        if !self.live {
            let error = work();
            return self.fleet_checked(error, cx);
        }
        self.fleet_card.checking = true;
        cx.notify();
        self.fleet_card._task = Some(cx.spawn(async move |this, cx| {
            let error = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| this.fleet_checked(error, cx)).ok();
        }));
    }

    fn fleet_checked(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.fleet_card.checking = false;
        self.fleet_card.error = error;
        self.update_reads.ask_again();
        cx.notify();
    }
}

fn status(read: &Read, name: &str, target: &str, app: &str, update: Option<&FleetUpdate>, now: f64) -> Status {
    let build = update.map(|u| update_menu::ListedBuild {
        current: u.current.as_deref(),
        current_sha256: u.current_sha256.as_deref(),
        target_sha256: u.target_sha256.as_deref(),
    });
    read.status_with_build(name, target, app, build, now)
}

fn menu_row(key: &str, name: String, status: &Status, update: Option<&FleetUpdate>) -> FleetRow {
    let (tone, phase) = match status.mark {
        Mark::Current => (Tone::Done, Some(Phase::Done)),
        Mark::Checking | Mark::Behind => (Tone::Off, Some(Phase::Still)),
        Mark::Preparing => (Tone::Working, Some(Phase::GettingReady(None))),
        Mark::Prepared => (Tone::Working, Some(Phase::Ready)),
        Mark::Switching => (Tone::Working, Some(Phase::Switching)),
        Mark::Away => (Tone::Off, Some(Phase::Off)),
        Mark::Failed => (Tone::Warning, None),
    };
    let line = Line {
        tone,
        phase,
        words: status
            .detail
            .clone()
            .unwrap_or_else(|| status.label.clone()),
        brief: status.label.clone(),
        short: None,
    };
    let standing = Standing {
        line,
        target: update.map(|u| u.target.clone()).unwrap_or_default(),
        target_sha256: update.and_then(|u| u.target_sha256.clone()),
        can_update: status.mark == Mark::Failed && update.is_some_and(|u| u.can_retry),
    };
    FleetRow {
        key: key.into(),
        name,
        standing,
    }
}
