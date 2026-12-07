//! The first run: what the window shows until the box says you've had it (`welcomed` in
//! `kuvo/setup`). One step at a time in a card on the dotted backdrop: a welcome, the coding agents
//! and plans to sign in to, what macOS must allow the program agents run under (only on a Mac
//! whose Kuvo says one isn't allowed yet: [`crate::permissions`]), and where to work (a computer,
//! and a folder on it); then the window opens on its landing view, set to start where you picked.
//!
//! Every fact is the box's: the accounts, how each stands and what can be done with it, in its
//! words (`kuvo/sign-in/accounts`: `plan` keeps the plans in the list and the keys apart, `added`
//! leaves out an account you added beside an agent's own); the models that need no account and
//! whether there's anything to ask about them at all (`kuvo/models/offered`'s `free`; `kuvo/setup/ready`); your computers
//! (`kuvo/computers`); and the folders worth starting in (`kuvo/folders/suggested`, browsed with
//! `kuvo/folders`). Signing in happens in place, under the account's row, with Settings' own
//! sign-in ([`SignIn`]); nothing here opens Settings or leaves the flow.
//!
//! The welcome lists the coding agents as the box words them (`kuvo/setup/ready`'s `welcome`,
//! #5629), one row each ([`crate::agent_rows`]): Sign In and Install there run the same sign-in
//! and install as the agents' step, the row changing in place.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::accounts::{AccountEntry, Accounts, Side, State, said};
use kuvo_box::areas::Computer;
use kuvo_box::bot_import::{Asked, Choice, Preview, Run, RunBotState, RunFrame, RunState, Standing};
use kuvo_box::follow::{Follow, Followed};
use kuvo_box::folders::{Folder, SuggestedFolders, Unreadable};
use kuvo_box::models::{Offered, OfferedModel, StartIn};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize,
    backdrop::backdrop,
    small::{Switch, spinner},
    theme::{radius, space},
};

use crate::agent_rows::{self, Pressed};
use crate::areas::Reading;
use crate::settings::sign_in::{self, SignIn};
use crate::workspace::{BoxState, held_words};
use crate::{ToggleAppearance, computers, time, title_bar};

/// How many times, and how long apart, the box is asked again whether there's anything to ask
/// about your accounts, while it says a side can't tell yet.
const READY_AGAIN: u32 = 5;
const READY_PAUSE: std::time::Duration = std::time::Duration::from_secs(2);
/// How wide its card is, where the window has the room.
const CARD: f32 = 560.;

/// Which card shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Welcome,
    /// Bringing bots over from another app inside the Welcome card (09b–09d).
    Import,
    /// The coding agents and plans, to sign in to.
    Agents,
    /// The accounts a key is entered for, behind "Use an API Key Instead…" (part of Agents).
    Keys,
    /// What macOS must allow the program this Mac's agents run under, each with its own Open
    /// System Settings; only where this Mac's Kuvo says one isn't allowed yet.
    Allow,
    /// A computer, and a folder on it.
    Where,
    /// A folder chosen by looking through the computer's folders (part of Where).
    Browse,
}

impl Step {
    /// Which of the dots it's at (`allow`: whether the permissions' step is among them).
    fn dot(self, allow: bool) -> usize {
        match self {
            Step::Welcome | Step::Import => 0,
            Step::Agents | Step::Keys => 1,
            Step::Allow => 2,
            Step::Where | Step::Browse => 2 + usize::from(allow),
        }
    }
}

/// Try Again on this computer's row, where its Kuvo couldn't start: the window reaches it again.
pub struct TryAgain;

/// This computer's row on the welcome, as it shows now: only while its Kuvo isn't ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComputerRow {
    /// Its Kuvo is starting: the box's words ("Setting up this Mac…"), with a spinner.
    Starting(SharedString),
    /// It couldn't start: the box's words ("Couldn’t start"), why, and Try Again.
    Failed { title: SharedString, why: SharedString },
    /// It's older than this app: its name, and that it needs an update.
    Held(SharedString),
}

/// The first run is done: the window opens on its landing view, to start in `place`.
pub struct Finished {
    pub place: StartIn,
}

/// A folder being looked through, as the box lists it.
#[derive(Clone, Debug, PartialEq)]
enum Listed {
    Reading,
    Ready(Folder),
    /// The computer wouldn't let it be read, in the box's words.
    Unreadable(Unreadable),
    Failed(String),
}

pub struct FirstRun {
    client: BoxClient,
    live: bool,
    step: Step,
    box_state: BoxState,
    box_name: SharedString,
    /// This computer in its box's words, as last read (`kuvo/info`'s `thisComputer`): its row's
    /// words while its Kuvo starts or if it couldn't (none from an older box).
    this_computer: Option<kuvo_box::info::ThisComputer>,
    accounts: Reading<Accounts>,
    offered: Reading<Offered>,
    /// Whether the box says there's nothing to ask about your accounts (`kuvo/setup/ready`).
    ready: Reading<bool>,
    /// The welcome's coding agents as the box words them (`kuvo/setup/ready`'s `welcome`): the
    /// last it sent (none from an older box).
    welcome: Option<kuvo_box::setup::Welcome>,
    /// The welcome's agents to install are shown.
    install_open: bool,
    /// The agents just signed in to from the welcome, until the box has said how they stand now.
    confirming: HashSet<String>,
    /// Which ask of that is the latest (an older one's answer is dropped), and how many times
    /// it's been asked again because the box couldn't say yet (`pending`).
    ready_asked: u64,
    ready_again: u32,
    /// The box said a side can't tell yet, and it's being asked again.
    waits_for_ready: bool,
    computers: Reading<Vec<Computer>>,
    folders: Reading<SuggestedFolders>,
    /// The computer picked, by its key (none: the box's own).
    computer: Option<String>,
    /// Where the first session starts (none: not picked yet).
    place: Option<StartIn>,
    /// A folder chosen by looking through the computer's, listed with the suggested ones.
    chosen: Option<String>,
    /// The folder being looked through, and what the box says is in it; and the folder it was
    /// opened from, to go back up to where the box couldn't list this one.
    browsing: Option<(String, Listed)>,
    browsed_from: Option<String>,
    /// Which read of the accounts is the latest asked for: an older one's answer is dropped.
    accounts_asked: u64,
    /// How many times in a row the box said it's still reading its providers.
    providers_tries: u32,
    /// The box's Try Again for its coding agents, while it goes.
    starting_agents: bool,
    /// The accounts just signed in to, until the box has said how they stand now.
    checking: HashSet<String>,
    /// A sign-in under way in place: its account's key, and the sign-in.
    sign_in: Option<(String, Entity<SignIn>)>,
    sign_in_watch: Vec<Subscription>,
    /// The accounts whose agent is being installed, and what last went wrong with one, by key.
    installing: HashSet<String>,
    problems: HashMap<String, String>,
    /// Now, as the folders' times count from it (fixed for shots).
    now: Option<f64>,
    /// What macOS allows this Mac's agents, as the window's own reads it (none: not asked).
    permissions: Option<Entity<crate::permissions::HeadsUp>>,
    /// Whether the permissions' step has been shown: it stays one of the steps, back and forth,
    /// once what it asked is allowed.
    allow_shown: bool,
    /// Other bot apps this computer found at their usual places (`bots.import`), offered on the
    /// welcome until skipped.
    found: Vec<kuvo_box::bot_import::Source>,
    offer_skipped: bool,
    /// In-card bot import flow (drafts 09b–09d): preview, selected keys, active/finished run.
    import_preview: Reading<Preview>,
    import_picked: HashSet<String>,
    import_starting: bool,
    import_problem: Option<String>,
    import_run: Option<Run>,
    _import_follow: Option<Follow<Followed<RunFrame>>>,
    _import_follow_task: Option<Task<()>>,
    focus: FocusHandle,
    wants_focus: bool,
    scroll: ScrollHandle,
    tasks: Vec<Task<()>>,
    _permissions: Option<Subscription>,
}

impl EventEmitter<Finished> for FirstRun {}
impl EventEmitter<TryAgain> for FirstRun {}
impl EventEmitter<crate::workspace::Switch> for FirstRun {}

/// An account's key in this view: which side it's on, and its id.
fn key_of(entry: &AccountEntry) -> String {
    format!("{}-{}", if entry.side == Side::Agents { "agent" } else { "account" }, entry.integration.id)
}

/// A path as it reads from the computer's home folder (`~/Projects/api`), where it's in it.
pub(crate) fn from_home(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// A folder's name: the last part of its path.
fn name_of(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().filter(|last| !last.is_empty()).unwrap_or(path).to_owned()
}

impl FirstRun {
    pub fn new(client: BoxClient, live: bool, box_state: BoxState, box_name: SharedString, this_computer: Option<kuvo_box::info::ThisComputer>, cx: &mut Context<Self>) -> FirstRun {
        let mut run = FirstRun {
            client,
            live,
            step: Step::Welcome,
            box_state,
            box_name,
            this_computer,
            accounts: Reading::NotYet,
            offered: Reading::NotYet,
            ready: Reading::NotYet,
            welcome: None,
            install_open: false,
            confirming: HashSet::new(),
            ready_asked: 0,
            ready_again: 0,
            waits_for_ready: false,
            computers: Reading::NotYet,
            folders: Reading::NotYet,
            computer: None,
            place: None,
            chosen: None,
            browsing: None,
            browsed_from: None,
            accounts_asked: 0,
            providers_tries: 0,
            starting_agents: false,
            checking: HashSet::new(),
            sign_in: None,
            sign_in_watch: Vec::new(),
            installing: HashSet::new(),
            problems: HashMap::new(),
            now: None,
            permissions: None,
            allow_shown: false,
            found: Vec::new(),
            offer_skipped: false,
            import_preview: Reading::NotYet,
            import_picked: HashSet::new(),
            import_starting: false,
            import_problem: None,
            import_run: None,
            _import_follow: None,
            _import_follow_task: None,
            focus: cx.focus_handle(),
            wants_focus: true,
            scroll: ScrollHandle::new(),
            tasks: Vec::new(),
            _permissions: None,
        };
        run.read(cx);
        run
    }

    /// What macOS allows this Mac's agents: where it says one isn't allowed yet, a step of its
    /// own before where to work.
    pub fn set_permissions(&mut self, permissions: Entity<crate::permissions::HeadsUp>, cx: &mut Context<Self>) {
        self._permissions = Some(cx.observe(&permissions, |_, _, cx| cx.notify()));
        self.permissions = Some(permissions);
    }

    /// Whether the permissions' step is one of the steps: shown already, or this Mac's Kuvo says
    /// something isn't allowed yet.
    fn allows(&self, cx: &App) -> bool {
        self.allow_shown || self.permissions.as_ref().is_some_and(|permissions| permissions.read(cx).asks())
    }

    /// The step after the agents: the permissions', where it's one of them, else where to work.
    fn after_agents(&self, cx: &App) -> Step {
        if self.allows(cx) { Step::Allow } else { Step::Where }
    }

    /// What macOS allows this Mac's agents, as the step reads it.
    pub fn permissions(&self) -> Option<&Entity<crate::permissions::HeadsUp>> {
        self.permissions.as_ref()
    }

    // MARK: What it shows, for the window and for tests

    pub fn step(&self) -> Step {
        self.step
    }

    /// Where the first session starts, as picked so far.
    pub fn place(&self) -> Option<&StartIn> {
        self.place.as_ref()
    }

    /// This computer's row on the welcome: none once its Kuvo is ready (the card opens on the
    /// agents); while it starts or if it couldn't, in its box's words where it said them.
    pub fn computer_row(&self) -> Option<ComputerRow> {
        let words = self.this_computer.as_ref();
        Some(match &self.box_state {
            BoxState::Connected => return None,
            // (An older box said no words: its name, and how it stands, as before.)
            BoxState::Connecting => ComputerRow::Starting(words.map_or_else(|| format!("{} · Starting…", self.box_name), |words| words.starting.clone()).into()),
            BoxState::Unreachable(why) => ComputerRow::Failed { title: words.map_or_else(|| self.box_name.to_string(), |words| words.failed.clone()).into(), why: why.clone().into() },
            BoxState::Held => ComputerRow::Held(self.box_name.clone()),
        })
    }

    /// The sign-in under way in place, and whose it is (its account's key).
    pub fn sign_in(&self) -> Option<(&str, &Entity<SignIn>)> {
        self.sign_in.as_ref().map(|(key, sheet)| (key.as_str(), sheet))
    }

    pub fn set_now(&mut self, now: f64) {
        self.now = Some(now);
    }

    /// How the box stands with this window, and its name, as the window says them.
    pub fn set_box(&mut self, state: BoxState, name: SharedString, this_computer: Option<kuvo_box::info::ThisComputer>, cx: &mut Context<Self>) {
        let reached = self.box_state != BoxState::Connected && state == BoxState::Connected;
        if self.box_state != state || self.box_name != name || (this_computer.is_some() && self.this_computer != this_computer) {
            self.box_state = state;
            self.box_name = name;
            // (Kept as last read: an older box says none.)
            self.this_computer = this_computer.or(self.this_computer.take());
            cx.notify();
        }
        // Reached (again, or let go by its update): what it couldn't say before is asked now.
        if reached && (!matches!(self.accounts, Reading::Ready(_)) || !matches!(self.offered, Reading::Ready(_)) || !matches!(self.ready, Reading::Ready(_)) || !matches!(self.folders, Reading::Ready(_))) {
            self.read(cx);
        }
    }

    /// Your computers, as the box lists them (the window reads and follows them).
    pub fn set_computers(&mut self, computers: Reading<Vec<Computer>>, cx: &mut Context<Self>) {
        if self.computers != computers {
            self.computers = computers;
            cx.notify();
        }
    }

    /// Runs `work` against the box (in the app off this thread; in tests and shots at once).
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut FirstRun, T, &mut Context<FirstRun>) + 'static, cx: &mut Context<Self>) {
        let client = self.client.clone();
        if !self.live {
            let done = work(&client);
            then(self, done, cx);
            cx.notify();
            return;
        }
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| {
                then(this, done, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Reads everything the steps draw from the box.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.read_accounts(cx);
        self.read_folders(cx);
        // (Known places only, once: nothing here looks through the disk.)
        if self.found.is_empty() {
            self.run(|client| client.bot_import_offer(), |this, read, _| this.found = read.unwrap_or_default(), cx);
        }
    }

    /// Skip for Now, on the welcome's offer (or on the in-card Choose step).
    pub fn skip_offer(&mut self, cx: &mut Context<Self>) {
        self.offer_skipped = true;
        if self.step == Step::Import && self.import_run.is_none() {
            self.show(Step::Welcome, cx);
        } else {
            cx.notify();
        }
    }

    /// Bring Them Over, on the welcome's offer: stays inside the Welcome card (draft 09b).
    pub fn take_offer(&mut self, cx: &mut Context<Self>) {
        self.close_sign_in(cx);
        self.import_problem = None;
        self.import_run = None;
        self.import_starting = false;
        self.import_preview = Reading::NotYet;
        self.show(Step::Import, cx);
        let asked: Vec<Asked> = self
            .found
            .iter()
            .map(|s| Asked { source: s.source.clone(), path: Some(s.path.clone()) })
            .collect();
        self.run(
            move |client| client.bot_import_preview(&asked),
            |this, read, _| match read {
                Ok(preview) => {
                    this.import_picked = preview
                        .bots
                        .iter()
                        .filter(|b| b.selected && b.state != Standing::UpToDate)
                        .map(|b| b.key.clone())
                        .collect();
                    this.import_preview = Reading::Ready(preview);
                }
                Err(error) => {
                    this.import_preview = Reading::Failed(said(&error));
                }
            },
            cx,
        );
    }

    /// Toggles whether a bot is brought over on the in-card Choose step (draft 09b).
    pub fn toggle_import_bot(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.import_picked.remove(key) {
            self.import_picked.insert(key.to_owned());
        }
        cx.notify();
    }

    /// Starts bringing the picked bots over inside the Welcome card (draft 09b → 09c).
    pub fn start_import(&mut self, cx: &mut Context<Self>) {
        if self.import_starting || self.import_run.is_some() {
            return;
        }
        let Reading::Ready(preview) = &self.import_preview else { return };
        let choices: Vec<Choice> = preview
            .bots
            .iter()
            .filter(|b| self.import_picked.contains(&b.key))
            .map(kuvo_box::bot_import::Bot::bring)
            .collect();
        if choices.is_empty() {
            return;
        }
        let token = preview.token.clone();
        self.import_starting = true;
        self.import_problem = None;
        self.run(
            move |client| client.bot_import_apply(&token, &choices, true),
            |this, read, cx| {
                this.import_starting = false;
                match read {
                    Ok(run) => {
                        this.import_run = Some(run);
                        this.follow_import_run(cx);
                    }
                    Err(error) => {
                        this.import_problem = Some(said(&error));
                    }
                }
            },
            cx,
        );
    }

    /// Retries a single failed bot inside the First Run card.
    pub fn retry_import_bot(&mut self, key: String, cx: &mut Context<Self>) {
        self.import_problem = None;
        self.run(
            move |client| client.bot_import_retry(&key),
            |this, read, cx| match read {
                Ok(run) => {
                    this.import_run = Some(run);
                    this.follow_import_run(cx);
                }
                Err(error) => {
                    this.import_problem = Some(said(&error));
                }
            },
            cx,
        );
    }

    /// Refreshes the in-card import run (used by tests/shots when driving stand-in state).
    pub fn refresh_import_run(&mut self, cx: &mut Context<Self>) {
        self.run(
            |client| client.bot_import_run(false),
            |this, read, _| {
                if let Ok(Some(run)) = read {
                    this.import_run = Some(run);
                }
            },
            cx,
        );
    }

    /// The current in-card import run, if one has started.
    pub fn import_run(&self) -> Option<&Run> {
        self.import_run.as_ref()
    }

    /// Continue on the in-card Done step (draft 09d): clears the run on the box and moves on.
    pub fn finish_import(&mut self, cx: &mut Context<Self>) {
        if self.import_run.as_ref().is_some_and(|r| r.state == RunState::Running) {
            return;
        }
        self._import_follow = None;
        self._import_follow_task = None;
        self.import_run = None;
        self.offer_skipped = true;
        self.run(|client| client.bot_import_done(), |_, _, _| {}, cx);
        self.show(Step::Agents, cx);
    }

    fn follow_import_run(&mut self, cx: &mut Context<Self>) {
        if !self.live {
            return;
        }
        if self._import_follow.is_some() {
            return;
        }
        let follow = self.client.follow_bot_import_run();
        let updates = follow.updates().clone();
        self._import_follow = Some(follow);
        self._import_follow_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(frame) = updates.recv().await {
                let alive = this
                    .update(cx, |this, cx| {
                        if let Followed::Now(frame) = frame
                            && let Some(run) = frame.run
                        {
                            this.import_run = Some(run);
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    fn found_names_and_here(&self) -> (String, String) {
        let names: Vec<&str> = self.found.iter().map(|source| source.name.as_str()).collect();
        let named = match names.as_slice() {
            [one] => (*one).to_owned(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => String::new(),
        };
        let here = if self.client.here() && cfg!(target_os = "macos") { "this Mac".to_owned() } else { self.box_name.to_string() };
        (named, here)
    }

    /// The welcome's offer to bring bots over: other bot apps found here, until skipped.
    fn import_offer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.found.is_empty() || self.offer_skipped {
            return None;
        }
        let c = cx.theme().colors.clone();
        let (named, here) = self.found_names_and_here();
        Some(
            div()
                .debug_selector(|| "first-run-import".into())
                .flex()
                .items_start()
                .gap(space::S3)
                .px(space::S4)
                .py(space::S3)
                .rounded(radius::POPOVER)
                .border_1()
                .border_color(c.border)
                .bg(c.card)
                .child(icon_tile(IconName::Bot, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(space::S0_5)
                        .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(format!("We found {named} on {here}")))
                        .child(
                            div()
                                .pt(space::S2)
                                .flex()
                                .items_center()
                                .gap(space::S2)
                                // (A real button: an arrow on a quiet one read as skipping it.)
                                .child(div().debug_selector(|| "first-run-import-go".into()).child(Button::new("first-run-import-go", "Bring Them Over").size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.take_offer(cx)))))
                                .child(div().debug_selector(|| "first-run-import-skip".into()).child(Button::new("first-run-import-skip", "Skip for Now").ghost().quiet().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.skip_offer(cx))))),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The accounts, and with them the models offered (a sign-in changes both).
    fn read_accounts(&mut self, cx: &mut Context<Self>) {
        self.ask_accounts(cx);
        self.run(|client| client.offered_models(None, None), |this, read, _| this.offered = keeping(read, &this.offered), cx);
        self.ready_again = 0;
        self.read_ready(cx);
    }

    /// The accounts alone.
    fn ask_accounts(&mut self, cx: &mut Context<Self>) {
        self.accounts_asked += 1;
        let asked = self.accounts_asked;
        self.run(
            |client| client.sign_in_accounts(),
            move |this, read, cx| {
                // (Unless they've been asked for again since: the later answer is the one shown.)
                if asked != this.accounts_asked {
                    return;
                }
                // An account just signed in to that couldn't be read again says so, rather than
                // offering to sign in as if nothing had happened.
                if let Err(error) = &read {
                    for key in this.checking.clone() {
                        this.problems.insert(key, format!("Its account couldn’t be read again. {}", said(error)));
                    }
                }
                this.checking.clear();
                this.accounts = keeping(read, &this.accounts);
                this.ask_again(cx);
            },
            cx,
        );
    }

    /// As the accounts shown are: while the box says its coding agents restart, read again a
    /// moment on, as what it says changes by itself; while it's still reading its providers, the
    /// accounts alone soon, more slowly each time, until they come. A later read since has its own.
    fn ask_again(&mut self, cx: &mut Context<Self>) {
        let restarting = matches!(&self.accounts, Reading::Ready(accounts) if accounts.agents_down.as_ref().is_some_and(kuvo_box::Refusal::agents_restarting));
        let providers_reading = matches!(&self.accounts, Reading::Ready(accounts) if accounts.providers_reading());
        let tries = self.providers_tries;
        self.providers_tries = if providers_reading { tries.saturating_add(1) } else { 0 };
        let again = if providers_reading { Some(kuvo_box::accounts::providers_again(tries)) } else { restarting.then(|| std::time::Duration::from_secs(5)) };
        let Some(again) = again.filter(|_| self.live) else { return };
        let asked = self.accounts_asked;
        self.tasks.push(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(again).await;
            this.update(cx, |this, cx| {
                if asked == this.accounts_asked {
                    if providers_reading { this.ask_accounts(cx) } else { this.read_accounts(cx) }
                }
            })
            .ok();
        }));
    }

    /// Asks the box whether there's anything to ask about your accounts. While it says a side
    /// can't tell yet (`pending`: starting, or still listing an agent's models), it's asked again
    /// in a moment, a few times: the welcome waits that long before it goes on.
    fn read_ready(&mut self, cx: &mut Context<Self>) {
        self.ready_asked += 1;
        let asked = self.ready_asked;
        self.run(
            |client| client.first_run_ready(),
            move |this, read, cx| {
                // (The latest asked for is the one gone by. One it couldn't say is not ready,
                // never what it said before a change.)
                if asked != this.ready_asked {
                    return;
                }
                let pending = read.as_ref().is_ok_and(|said| !said.ready && !said.pending.is_empty());
                // (Whatever it answered, a row signed in from the welcome stops waiting for it.)
                this.confirming.clear();
                this.ready = match read {
                    Ok(said) => {
                        // (Where the agents couldn't be read just now, the rows shown stay.)
                        if said.welcome.is_some() {
                            this.welcome = said.welcome;
                        }
                        Reading::Ready(said.ready)
                    }
                    Err(error) => Reading::Failed(said(&error)),
                };
                if pending && this.live && this.ready_again < READY_AGAIN {
                    this.ready_again += 1;
                    this.waits_for_ready = true;
                    let again = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(READY_PAUSE).await;
                        this.update(cx, |this, cx| {
                            if asked == this.ready_asked {
                                this.read_ready(cx);
                            }
                        })
                        .ok();
                    });
                    this.tasks.push(again);
                } else {
                    this.waits_for_ready = false;
                }
            },
            cx,
        );
    }

    fn read_folders(&mut self, cx: &mut Context<Self>) {
        self.run(
            |client| client.suggested_folders(),
            |this, read, _| {
                this.folders = keeping(read, &this.folders);
                // The folder worked in latest is picked to begin with; with none suggested, the
                // choice is left to make.
                if this.place.is_none()
                    && let Reading::Ready(suggested) = &this.folders
                    && let Some(first) = suggested.folders.first()
                {
                    this.place = Some(StartIn::Project(first.path.clone()));
                }
            },
            cx,
        );
    }

    // MARK: The box's facts, as the steps list them

    /// The plans the first run lists: the coding agents' accounts, then the engine's plans, each
    /// as the box says it (`plan`), in its order; an account you added beside an agent's own is
    /// left to Settings (`added`), so each agent has one row.
    pub fn plans(&self) -> Vec<&AccountEntry> {
        let Reading::Ready(accounts) = &self.accounts else { return Vec::new() };
        accounts.agents.iter().chain(&accounts.engine).filter(|entry| entry.plan && !entry.added).collect()
    }

    /// The accounts a key (or the computer's credentials) is entered for, kept apart.
    pub fn keys(&self) -> Vec<&AccountEntry> {
        let Reading::Ready(accounts) = &self.accounts else { return Vec::new() };
        accounts.agents.iter().chain(&accounts.engine).filter(|entry| !entry.plan && !entry.added).collect()
    }

    /// The models that need no account, as the box offers them.
    fn free_models(&self) -> Vec<&OfferedModel> {
        match &self.offered {
            Reading::Ready(offered) => offered.models.iter().filter(|model| model.free && model.is_offered()).collect(),
            _ => Vec::new(),
        }
    }

    /// Whether the box says a first run has nothing to ask about your accounts (`kuvo/setup/ready`:
    /// a model on one of them runs already and no plan needs you). Then the welcome goes straight
    /// on to where to work. The box decides; one that couldn't say isn't taken as ready.
    pub fn ready(&self) -> bool {
        matches!(self.ready, Reading::Ready(true))
    }

    /// Your own computers, the box's first (one that isn't yours is left out).
    fn own_computers(&self) -> Vec<&Computer> {
        match &self.computers {
            Reading::Ready(computers) => computers.iter().collect(),
            _ => Vec::new(),
        }
    }

    /// The computer picked, where it isn't the box's own.
    fn elsewhere(&self) -> Option<&Computer> {
        let key = self.computer.as_ref()?;
        self.own_computers().into_iter().find(|computer| &computer.key == key && !computer.here)
    }

    /// The computer's name as the steps say it: "This Mac" for this Mac's own.
    fn computer_name(&self) -> SharedString {
        match self.elsewhere() {
            Some(computer) => computer.name.clone().into(),
            None => self.box_name.clone(),
        }
    }

    /// The same in a sentence: a Mac's says its title ("on This Mac"), as it always has; elsewhere
    /// "this PC" and "this computer" are said as words.
    fn in_a_sentence(name: &str) -> String {
        if cfg!(target_os = "macos") { name.to_owned() } else { crate::launch::in_words(name) }
    }

    /// Whether the step's way on can be taken now.
    pub fn can_go_on(&self, cx: &App) -> bool {
        if self.client.gate().is_held() {
            return false;
        }
        match self.step {
            // (Once the box has said its accounts and models, or that it can't: whether the next
            // step is passed over goes by them.)
            Step::Welcome => self.box_state == BoxState::Connected && !self.settling(),
            Step::Import => match &self.import_run {
                Some(run) => run.state != RunState::Running,
                None => !self.import_picked.is_empty() && !self.import_starting,
            },
            Step::Agents | Step::Keys => true,
            // (Once nothing is asked about: else Not Now is the way on.)
            Step::Allow => !self.permissions.as_ref().is_some_and(|permissions| permissions.read(cx).asks()),
            Step::Where => self.place.is_some() && self.elsewhere().is_none(),
            Step::Browse => matches!(self.browsing, Some((_, Listed::Ready(_)))),
        }
    }

    // MARK: Moving through it

    fn show(&mut self, step: Step, cx: &mut Context<Self>) {
        self.step = step;
        self.allow_shown |= step == Step::Allow;
        self.wants_focus = true;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    /// The step's way on (its button, or Return).
    pub fn go_on(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_on(cx) {
            return;
        }
        match self.step {
            Step::Welcome => {
                // (A sign-in opened from the welcome's rows is given up, as every step's is.)
                self.close_sign_in(cx);
                self.show(Step::Agents, cx)
            }
            Step::Import => match &self.import_run {
                Some(run) if run.state != RunState::Running => self.finish_import(cx),
                Some(_) => {}
                None => self.start_import(cx),
            },
            Step::Agents => {
                self.close_sign_in(cx);
                let next = self.after_agents(cx);
                self.show(next, cx);
            }
            Step::Allow => self.show(Step::Where, cx),
            Step::Keys => {
                self.close_sign_in(cx);
                self.show(Step::Agents, cx);
            }
            Step::Where => {
                if let Some(place) = self.place.clone() {
                    self.close_sign_in(cx);
                    cx.emit(Finished { place });
                }
            }
            Step::Browse => self.use_browsed(cx),
        }
    }

    /// Back a step (its button, or Escape).
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.client.gate().is_held() {
            return;
        }
        match self.step {
            Step::Welcome => {}
            Step::Import => {
                if self.import_run.is_none() {
                    self.skip_offer(cx);
                }
            }
            Step::Agents => {
                self.close_sign_in(cx);
                self.show(Step::Welcome, cx);
            }
            Step::Keys => {
                self.close_sign_in(cx);
                self.show(Step::Agents, cx);
            }
            Step::Allow => self.show(Step::Agents, cx),
            Step::Where => {
                let back = if self.allow_shown { Step::Allow } else { Step::Agents };
                self.show(back, cx)
            }
            Step::Browse => {
                self.browsing = None;
                self.show(Step::Where, cx);
            }
        }
    }

    /// The accounts a key is entered for, in the plans' place.
    /// Not Now on the permissions' step: what it asked about is put off (the box keeps that), and
    /// on to where to work.
    pub fn not_now(&mut self, cx: &mut Context<Self>) {
        if self.step != Step::Allow {
            return;
        }
        if let Some(permissions) = self.permissions.clone() {
            permissions.update(cx, |permissions, cx| permissions.not_now(cx));
        }
        self.show(Step::Where, cx);
    }

    pub fn show_keys(&mut self, cx: &mut Context<Self>) {
        self.close_sign_in(cx);
        self.show(Step::Keys, cx);
    }

    // MARK: Accounts

    fn entry(&self, key: &str) -> Option<&AccountEntry> {
        let Reading::Ready(accounts) = &self.accounts else { return None };
        accounts.agents.iter().chain(&accounts.engine).find(|entry| key_of(entry) == key)
    }

    /// What an account's row offers: the box's first action that signs in or installs, where this
    /// app can do it from where it runs.
    fn offer(&self, entry: &AccountEntry) -> Option<kuvo_box::accounts::Action> {
        entry.actions.iter().find(|action| (action.signs_in() || action.id == "install") && action.offered(self.client.here())).cloned()
    }

    /// An account's button pressed: its agent installed, or its sign-in opened in place.
    pub fn act(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(key).cloned() else { return };
        let Some(action) = self.offer(&entry) else { return };
        self.problems.remove(key);
        if action.id == "install" {
            self.install(&entry, cx);
        } else {
            self.open_sign_in(&entry, cx);
        }
        cx.notify();
    }

    fn install(&mut self, entry: &AccountEntry, cx: &mut Context<Self>) {
        let key = key_of(entry);
        if !self.installing.insert(key.clone()) {
            return;
        }
        let (account, name) = (entry.integration.id.clone(), entry.integration.name.clone());
        self.run(
            // Installed, its accounts are read again in the same piece of work: what the box says
            // of it then is what the next step goes by (before it, it offered only Install).
            move |client| client.install_agent(&account).map(|installed| {
                let read = installed.installed.then(|| client.sign_in_accounts());
                (installed, read)
            }),
            move |this, done, cx| {
                this.installing.remove(&key);
                match done {
                    Ok((installed, read)) if installed.installed => {
                        // (A read asked for before the install ended is older than this one.)
                        this.accounts_asked += 1;
                        this.checking.clear();
                        // (What's installed may be what was wanted: asked of the box again.)
                        this.read_ready(cx);
                        match read {
                            Some(Ok(accounts)) => {
                                this.accounts = Reading::Ready(accounts);
                                this.ask_again(cx);
                            }
                            Some(Err(error)) => drop(this.problems.insert(key.clone(), format!("{name} is installed, but its account couldn’t be read again. {}", said(&error)))),
                            None => {}
                        }
                        // Installed: on to signing in, where its box now offers it, no other
                        // sign-in is under way, and its row is still on screen (a page opened in
                        // the browser from a step that doesn't show why would only confuse).
                        if this.sign_in.is_none()
                            && matches!(this.step, Step::Welcome | Step::Agents | Step::Keys)
                            && let Some(entry) = this.entry(&key).cloned()
                            && this.offer(&entry).is_some_and(|action| action.signs_in())
                        {
                            // (Its row may be behind the welcome's fold still: shown, with its sign-in.)
                            this.install_open = true;
                            this.open_sign_in(&entry, cx);
                        }
                    }
                    Ok((installed, _)) => drop(this.problems.insert(key.clone(), format!("{name} couldn’t be installed. {}", installed.message.unwrap_or_else(|| "It isn’t installed.".into())))),
                    Err(error) => drop(this.problems.insert(key.clone(), format!("{name} couldn’t be installed. {}", said(&error)))),
                }
            },
            cx,
        );
    }

    /// Opens an account's sign-in under its row (one at a time: another under way is given up).
    fn open_sign_in(&mut self, entry: &AccountEntry, cx: &mut Context<Self>) {
        self.close_sign_in(cx);
        let key = key_of(entry);
        let sheet = cx.new(|cx| SignIn::new(self.client.clone(), self.live, entry.side, &entry.integration.id, &entry.integration.name, cx).in_place());
        self.sign_in_watch = vec![
            // Signed in: its row says so (the accounts are read again as it closes).
            cx.observe(&sheet, |_: &mut FirstRun, sheet, cx| {
                if sheet.read(cx).step() == &sign_in::Step::Done {
                    sheet.update(cx, |sheet, cx| sheet.close(cx));
                }
            }),
            cx.subscribe(&sheet, |this: &mut FirstRun, sheet, closed: &sign_in::Closed, cx| {
                if let Some((key, _)) = this.sign_in.as_ref().filter(|(_, open)| *open == sheet) {
                    // Signed in: its row waits for the box's word on it, offering nothing.
                    if closed.signed_in {
                        this.checking.insert(key.clone());
                        this.confirming.insert(key.clone());
                    }
                    this.sign_in = None;
                    this.sign_in_watch.clear();
                    this.wants_focus = true;
                }
                // However it ended (a key may have gone in as it closed): read again.
                this.read_accounts(cx);
                cx.notify();
            }),
        ];
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        self.sign_in = Some((key, sheet));
        cx.notify();
    }

    /// Draws an account as its agent's installer runs (shots, which run no clock).
    #[cfg(feature = "stand-in")]
    pub fn show_installing(&mut self, key: &str, cx: &mut Context<Self>) {
        self.installing.insert(key.to_owned());
        cx.notify();
    }

    // MARK: The welcome's agents

    /// The welcome's coding agents, as the box last worded them.
    pub fn welcome_agents(&self) -> Option<&kuvo_box::setup::Welcome> {
        self.welcome.as_ref()
    }

    /// Something pressed among the welcome's agent rows: an agent's Sign In or Install (the same
    /// sign-in and install as its account's row), Cancel on an open sign-in, or a fold.
    pub fn press(&mut self, pressed: Pressed, cx: &mut Context<Self>) {
        match pressed {
            Pressed::Act(id, action) => {
                let Some(entry) = self.agent_entry(&id).cloned() else { return };
                let key = key_of(&entry);
                self.problems.remove(&key);
                if action.installs() {
                    self.install(&entry, cx);
                } else {
                    self.open_sign_in(&entry, cx);
                }
            }
            Pressed::Cancel(_) => self.close_sign_in(cx),
            Pressed::InstallFold => self.install_open = !self.install_open,
        }
        cx.notify();
    }

    /// A coding agent's own account (not one added beside it), by its id.
    fn agent_entry(&self, id: &str) -> Option<&AccountEntry> {
        let Reading::Ready(accounts) = &self.accounts else { return None };
        accounts.agents.iter().find(|entry| entry.side == Side::Agents && entry.integration.id == id && !entry.added)
    }

    /// Gives up the sign-in under way, on its engine too.
    pub fn close_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some((_, sheet)) = self.sign_in.clone() {
            sheet.update(cx, |sheet, cx| sheet.close(cx));
        }
    }

    // MARK: What macOS allows

    fn allow_step(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(permissions) = self.permissions.clone() else { return Vec::new() };
        let (title, line) = permissions.read(cx).heading();
        let asks = permissions.read(cx).asks();
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S2)
            .pt(space::S1)
            .child(Button::new("first-run-back", "Back").icon(IconName::ArrowLeft).ghost().on_click(cx.listener(|this, _, _, cx| this.go_back(cx))))
            .child(div().flex_1())
            .when(asks, |d| d.child(Button::new("first-run-not-now", "Not Now").ghost().on_click(cx.listener(|this, _, _, cx| this.not_now(cx)))))
            .child(Button::new("first-run-next", "Continue").primary().shortcut("↵").size(ButtonSize::Medium).disabled(!self.can_go_on(cx)).on_click(cx.listener(|this, _, _, cx| this.go_on(cx))))
            .into_any_element();
        vec![heading(&title, Some(&line), cx), self.body(vec![permissions.into_any_element()]), foot]
    }

    // MARK: Where to work

    pub fn pick_computer(&mut self, key: &str, cx: &mut Context<Self>) {
        let here = self.own_computers().into_iter().any(|computer| computer.key == key && computer.here);
        if !here && self.own_computers().iter().any(|computer| computer.key == key) {
            cx.emit(crate::workspace::Switch::To(key.to_owned()));
            return;
        }
        self.computer = None;
        cx.notify();
    }

    pub fn pick_place(&mut self, place: StartIn, cx: &mut Context<Self>) {
        self.place = Some(place);
        cx.notify();
    }

    /// Looks through the computer's folders, from `path` (none: its home folder).
    pub fn browse(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let path = path.unwrap_or_else(|| match &self.folders {
            Reading::Ready(suggested) if !suggested.home.is_empty() => suggested.home.clone(),
            _ => "~/".into(),
        });
        // (The folder this one is opened from, by the box's own name for it.)
        self.browsed_from = match &self.browsing {
            Some((_, Listed::Ready(folder))) if folder.path != path => Some(folder.path.clone()),
            _ => None,
        };
        self.browsing = Some((path.clone(), Listed::Reading));
        if self.step != Step::Browse {
            self.show(Step::Browse, cx);
        }
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        let asked = path.clone();
        self.run(
            move |client| client.folders_in(&asked),
            move |this, read, _| {
                // (Unless another folder's been opened meanwhile.)
                let Some((at, listed)) = &mut this.browsing else { return };
                if *at != path {
                    return;
                }
                *listed = match read {
                    Ok(folder) => {
                        // As the box names it (`~/` read as the home folder's own path).
                        if !folder.path.is_empty() {
                            *at = folder.path.clone();
                        }
                        Listed::Ready(folder)
                    }
                    Err(Ok(unreadable)) => Listed::Unreadable(unreadable),
                    Err(Err(error)) => Listed::Failed(said(&error)),
                };
            },
            cx,
        );
        cx.notify();
    }

    /// The folder looked at is the one to start in.
    fn use_browsed(&mut self, cx: &mut Context<Self>) {
        let Some((path, Listed::Ready(_))) = self.browsing.clone() else { return };
        self.browsing = None;
        let suggested = matches!(&self.folders, Reading::Ready(suggested) if suggested.folders.iter().any(|folder| folder.path == path));
        self.chosen = (!suggested).then(|| path.clone());
        self.place = Some(StartIn::Project(path));
        self.show(Step::Where, cx);
    }
}

/// What a read makes of what's shown: what it read, or (failing) what was there, else why.
fn keeping<T: Clone>(read: kuvo_box::Result<T>, before: &Reading<T>) -> Reading<T> {
    match (read, before) {
        (Ok(value), _) => Reading::Ready(value),
        (Err(_), Reading::Ready(value)) => Reading::Ready(value.clone()),
        (Err(error), _) => Reading::Failed(said(&error)),
    }
}

impl Focusable for FirstRun {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

// MARK: Drawing

/// An account's mark: the box's `service`, else its name's first letter.
fn mark(service: Option<&str>, name: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let size = px(32.);
    let tile = div().flex().flex_none().items_center().justify_center().size(size).rounded(radius::PILL).bg(c.sunken).border_1().border_color(c.border);
    match service.and_then(kuvo_ui::icon::Mark::of_service) {
        Some(mark) => tile.child(mark.in_tile(size)).into_any_element(),
        None => {
            let letter = name.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default();
            tile.text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(letter).into_any_element()
        }
    }
}

/// A round tile with an icon, where a row has no mark of its own.
pub(crate) fn icon_tile(icon: IconName, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div().flex().flex_none().items_center().justify_center().size(px(32.)).rounded(radius::PILL).bg(c.sunken).border_1().border_color(c.border).child(Icon::new(icon).color(c.icon)).into_any_element()
}

/// Rows in a list, divided by hairlines.
pub(crate) fn list(rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let mut card = div().flex().flex_col().flex_none().rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).overflow_hidden();
    for (ix, row) in rows.into_iter().enumerate() {
        card = card.child(div().when(ix > 0, |d| d.border_t_1().border_color(c.border)).child(row));
    }
    card.into_any_element()
}

/// A step's title, and the line under it.
pub(crate) fn heading(title: &str, line: Option<&str>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(space::S1)
        .child(div().debug_selector(|| "first-run-title".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(title.to_owned()))
        .children(line.map(|line| div().text_ui(TypeSize::Body).text_color(c.text_muted).child(line.to_owned())))
        .into_any_element()
}

/// A small label over a group.
fn label(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div().px(space::S1).text_ui(TypeSize::Caption).medium().text_color(c.text_faint).child(text.into()).into_any_element()
}

/// A line saying what's being waited for.
fn waiting(id: &'static str, words: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div().debug_selector(move || id.into()).flex().items_center().gap(space::S2).py(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(spinner(id, IconSize::Nav, c.text_muted)).child(words.to_owned()).into_any_element()
}

/// A title over a detail, as every row here has them.
pub(crate) fn two_lines(title: impl Into<SharedString>, detail: impl Into<SharedString>, detail_color: gpui::Hsla, cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().min_w_0().text_ui(TypeSize::Small).medium().text_color(c.text).truncate().child(title.into()))
        .child(div().min_w_0().text_ui(TypeSize::Caption).text_color(detail_color).truncate().child(detail.into()))
}

impl FirstRun {
    /// Something that couldn't be read, in the box's words, with a way to ask again.
    fn failed(&self, id: &'static str, why: &str, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(move || id.into())
            .py(space::S2)
            .child(kuvo_ui::Notice::said(format!("{id}-notice"), kuvo_ui::Tone::Error, why.to_owned()).trailing(
                div().debug_selector(move || format!("{id}-again")).child(Button::new(SharedString::from(format!("{id}-again")), "Try Again").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.read(cx)))),
            ))
            .into_any_element()
    }

    /// Back on the left, the step's way on at the right.
    fn foot(&self, back: bool, next: &'static str, cx: &mut Context<Self>) -> AnyElement {
        self.foot_as(back, next.into(), false, cx)
    }

    /// The same, the way on in the box's words (`quiet`: a quiet button, as Skip for now is).
    fn foot_as(&self, back: bool, next: SharedString, quiet: bool, cx: &mut Context<Self>) -> AnyElement {
        let button = Button::new("first-run-next", next).size(ButtonSize::Medium).loading(self.settling()).disabled(!self.can_go_on(cx)).on_click(cx.listener(|this, _, _, cx| this.go_on(cx)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .pt(space::S1)
            .when(back, |d| d.child(Button::new("first-run-back", "Back").icon(IconName::ArrowLeft).ghost().on_click(cx.listener(|this, _, _, cx| this.go_back(cx)))))
            .child(div().flex_1())
            .child(div().debug_selector(move || format!("first-run-next-{}", if quiet { "quiet" } else { "primary" })).child(if quiet { button.ghost().quiet() } else { button.primary().shortcut("↵") }))
            .into_any_element()
    }

    /// Whether the welcome still waits for the box's accounts and models before it can go on.
    fn settling(&self) -> bool {
        self.step == Step::Welcome && self.box_state == BoxState::Connected && !self.client.gate().is_held() && (matches!(self.accounts, Reading::NotYet) || matches!(self.offered, Reading::NotYet) || matches!(self.ready, Reading::NotYet) || self.waits_for_ready)
    }

    /// The scrolling middle of a card: what a step lists, however long.
    fn body(&self, children: Vec<AnyElement>) -> AnyElement {
        div().id("first-run-body").debug_selector(|| "first-run-body".into()).min_h_0().flex().flex_col().gap(space::S4).overflow_y_scroll().track_scroll(&self.scroll).children(children).into_any_element()
    }

    // MARK: In-card bot import (drafts 09b–09d)

    fn import_step(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        if let Some(run) = &self.import_run {
            let running = run.state == RunState::Running;
            let mut body: Vec<AnyElement> = Vec::new();
            if let Some(why) = &self.import_problem {
                body.push(kuvo_ui::Notice::said("first-run-import-problem", kuvo_ui::Tone::Error, why.clone()).into_any_element());
            }
            for group in &run.groups {
                let rows: Vec<AnyElement> = group
                    .bots
                    .iter()
                    .map(|bot| {
                        let key = bot.key.clone();
                        let selector = format!("first-run-import-run-{}", bot.key);
                        let status: AnyElement = match bot.state {
                            RunBotState::Imported | RunBotState::Updated => crate::bot_import::status_check(cx),
                            RunBotState::Working => div()
                                .flex()
                                .items_center()
                                .gap(space::S1_5)
                                .child(spinner(SharedString::from(format!("fr-spin-{}", bot.key)), IconSize::XSmall, c.accent))
                                .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Working…"))
                                .into_any_element(),
                            RunBotState::Waiting => div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Waiting").into_any_element(),
                            RunBotState::Failed | RunBotState::Other => {
                                let retry_key = key.clone();
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::S2)
                                    .child(crate::bot_import::status_error(cx))
                                    .when(!running, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!("fr-retry-{}", retry_key)), "Try Again")
                                                .size(ButtonSize::Small)
                                                .on_click(cx.listener(move |this, _, _, cx| this.retry_import_bot(retry_key.clone(), cx))),
                                        )
                                    })
                                    .into_any_element()
                            }
                        };
                        let name_col: AnyElement = if bot.state == RunBotState::Failed
                            && let Some(reason) = &bot.reason
                        {
                            two_lines(bot.name.clone(), reason.clone(), c.danger, cx).into_any_element()
                        } else {
                            div().flex_1().min_w_0().text_ui(TypeSize::Small).medium().text_color(c.text).truncate().child(bot.name.clone()).into_any_element()
                        };
                        div()
                            .debug_selector(move || selector)
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(14.))
                            .py(px(9.))
                            .child(crate::bot_import::bot_face(&bot.key, bot.look.as_ref(), px(28.)))
                            .child(name_col)
                            .child(status)
                            .into_any_element()
                    })
                    .collect();
                body.push(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child(group.name.clone()))
                        .child(list(rows, cx))
                        .into_any_element(),
                );
            }
            if !running
                && let Some(note) = &run.first_run_note
            {
                body.push(div().debug_selector(|| "first-run-import-note".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(note.clone()).into_any_element());
            }
            let subtitle = run.first_run_subtitle.as_deref().unwrap_or(&run.subtitle);
            let mut out = vec![heading(&run.title, Some(subtitle), cx), self.body(body)];
            if !running {
                out.push(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .pt(space::S1)
                        .child(div().flex_1())
                        .child(
                            div().debug_selector(|| "first-run-import-continue".into()).child(
                                Button::new("first-run-import-continue", "Continue")
                                    .primary()
                                    .shortcut("↵")
                                    .size(ButtonSize::Medium)
                                    .on_click(cx.listener(|this, _, _, cx| this.finish_import(cx))),
                            ),
                        )
                        .into_any_element(),
                );
            }
            return out;
        }

        // 09b: Choose inside Welcome card
        let (named, here) = self.found_names_and_here();
        let subtitle = if named.is_empty() {
            format!("On {here}. Nothing there is changed.")
        } else {
            format!("From {named} on {here}. Nothing there is changed.")
        };
        let mut body: Vec<AnyElement> = Vec::new();
        if let Some(why) = &self.import_problem {
            body.push(kuvo_ui::Notice::said("first-run-import-problem", kuvo_ui::Tone::Error, why.clone()).into_any_element());
        }
        let mut picked_new = 0usize;
        let mut picked_updates = 0usize;
        match &self.import_preview {
            Reading::NotYet => body.push(waiting("first-run-import-reading", "Looking through your bots…", cx)),
            Reading::Failed(why) => body.push(kuvo_ui::Notice::said("first-run-import-failed", kuvo_ui::Tone::Error, why.clone()).into_any_element()),
            Reading::Ready(preview) => {
                for group in &preview.groups {
                    let active: Vec<&kuvo_box::bot_import::Bot> = group.bots.iter().filter(|b| b.state != Standing::UpToDate).collect();
                    if active.is_empty() {
                        continue;
                    }
                    let rows: Vec<AnyElement> = active
                        .iter()
                        .map(|bot| {
                            let on = self.import_picked.contains(&bot.key);
                            if on {
                                if bot.existing_bot.is_some() {
                                    picked_updates += 1;
                                } else {
                                    picked_new += 1;
                                }
                            }
                            let key = bot.key.clone();
                            let selector = format!("first-run-import-pick-{}", bot.key);
                            let summary = bot.chips.join(" · ");
                            let this = cx.entity().downgrade();
                            div()
                                .debug_selector(move || selector)
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .px(px(14.))
                                .py(px(9.))
                                .child(crate::bot_import::bot_face(&bot.key, bot.look.as_ref(), px(28.)))
                                .child(two_lines(bot.name.clone(), summary, c.text_muted, cx))
                                .child(
                                    Switch::new(SharedString::from(format!("fr-sw-{}", bot.key)), on)
                                        .on_change(move |_, _, cx| {
                                            let _ = this.update(cx, |this, cx| this.toggle_import_bot(&key, cx));
                                        }),
                                )
                                .into_any_element()
                        })
                        .collect();
                    let heading = group.choose_title.as_deref().unwrap_or(&group.title).to_owned();
                    body.push(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(div().text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child(heading))
                            .child(list(rows, cx))
                            .into_any_element(),
                    );
                }
            }
        }
        let bring_label = crate::bot_import::bring_words(picked_new, picked_updates);
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .pt(space::S1)
            .child(
                div().debug_selector(|| "first-run-import-choose-skip".into()).child(
                    Button::new("first-run-import-choose-skip", "Skip for Now")
                        .ghost()
                        .size(ButtonSize::Medium)
                        .on_click(cx.listener(|this, _, _, cx| this.skip_offer(cx))),
                ),
            )
            .child(div().flex_1())
            .child(
                div().debug_selector(|| "first-run-import-go-now".into()).child(
                    Button::new("first-run-import-go-now", bring_label)
                        .primary()
                        .size(ButtonSize::Medium)
                        .loading(self.import_starting)
                        .disabled(picked_new + picked_updates == 0 || self.import_starting)
                        .on_click(cx.listener(|this, _, _, cx| this.start_import(cx))),
                ),
            )
            .into_any_element();
        vec![heading("Bring Your Bots Over", Some(&subtitle), cx), self.body(body), foot]
    }

    // MARK: Welcome

    fn welcome(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        // This computer's Kuvo, only while it isn't ready: starting, or why it couldn't.
        let mut body = Vec::new();
        if let Some(row) = self.computer_row() {
            body.push(list(vec![self.computer_row_drawn(row, cx)], cx));
        }
        // The coding agents, one row each, as the box words them (#5629), once it's ready.
        if let Some(welcome) = self.welcome.clone() {
            if self.box_state == BoxState::Connected {
                body.extend(self.down(cx));
                body.extend(self.agent_rows(&welcome, cx));
            }
            let next = welcome.next.clone();
            body.extend(self.import_offer(cx));
            return vec![heading(&welcome.title, welcome.line.as_deref(), cx), self.body(body), self.foot_as(false, next.label.into(), next.quiet, cx)];
        }
        // (A box before #5629 says no rows: what's signed in already, where that's all a session
        // needs, on one line.)
        let signed_in: Vec<&AccountEntry> = self.plans().into_iter().chain(self.keys()).filter(|entry| entry.state == State::SignedIn).collect();
        if self.ready() && !signed_in.is_empty() {
            let names = signed_in.iter().map(|entry| entry.integration.name.clone()).collect::<Vec<_>>().join(", ");
            let first = signed_in.first().map(|entry| mark(entry.service.as_deref(), &entry.integration.name, cx));
            body.push(list(vec![
                div()
                    .debug_selector(|| "first-run-signed-in".into())
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .px(space::S4)
                    .py(space::S3)
                    .children(first)
                    .child(two_lines(names, "Ready to use", c.text_muted, cx))
                    .child(Icon::new(IconName::Check).color(c.success))
                    .into_any_element(),
            ], cx));
        }
        body.extend(self.import_offer(cx));
        vec![heading("Welcome to Kuvo", None, cx), self.body(body), self.foot(false, "Get Started", cx)]
    }

    /// This computer's row: its words with a spinner while its Kuvo starts; why it couldn't, with
    /// Try Again; or that it needs an update.
    fn computer_row_drawn(&self, row: ComputerRow, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (selector, body, trailing): (&'static str, gpui::Div, AnyElement) = match row {
            ComputerRow::Starting(words) => (
                "first-run-computer-starting",
                div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(words),
                spinner("first-run-starting", IconSize::Nav, c.text_muted).into_any_element(),
            ),
            ComputerRow::Failed { title, why } => (
                "first-run-computer-failed",
                two_lines(title, why, c.danger, cx),
                div()
                    .debug_selector(|| "first-run-computer-again".into())
                    .child(Button::new("first-run-computer-again", "Try Again").size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(TryAgain))))
                    .into_any_element(),
            ),
            ComputerRow::Held(name) => ("first-run-computer-held", two_lines(name, "Needs an update", c.warning, cx), Icon::new(IconName::Warning).color(c.warning).into_any_element()),
        };
        div()
            .debug_selector(move || selector.into())
            .flex()
            .items_center()
            .gap(space::S3)
            .px(space::S4)
            .py(space::S3)
            .child(icon_tile(IconName::Computer, cx))
            .child(body)
            .child(trailing)
            .into_any_element()
    }

    /// The welcome's agent rows, with what's under way on each and its sign-in under it.
    fn agent_rows(&self, welcome: &kuvo_box::setup::Welcome, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let agent_id = |key: &str| key.strip_prefix("agent-").map(str::to_owned);
        let ready: HashSet<&str> = welcome.agents.iter().filter(|row| row.state == kuvo_box::setup::AgentState::Ready).map(|row| row.id.as_str()).collect();
        // Installing, or signed in and waiting for the box's word on it (until it says ready).
        let busy: HashSet<String> = self
            .installing
            .iter()
            .filter_map(|key| agent_id(key))
            .chain(self.checking.iter().chain(&self.confirming).filter_map(|key| agent_id(key)).filter(|id| !ready.contains(id.as_str())))
            .collect();
        let problems: HashMap<String, String> = self.problems.iter().filter_map(|(key, why)| Some((agent_id(key)?, why.clone()))).collect();
        let under = self.sign_in.as_ref().and_then(|(key, sheet)| Some((agent_id(key)?, sheet.clone().into_any_element())));
        let this = cx.entity().downgrade();
        let on: agent_rows::OnPress = std::rc::Rc::new(move |pressed, _, cx| {
            this.update(cx, |this, cx| this.press(pressed, cx)).ok();
        });
        let shown = agent_rows::Shown { welcome, busy: &busy, under, problems: &problems, here: self.client.here(), install_open: self.install_open };
        agent_rows::agent_rows(shown, on, cx)
    }

    // MARK: Agents and plans

    /// What an account's row ends in: a check once it's signed in; the box's first action that
    /// signs in or installs, in its words; "Installing…" while its installer runs; Cancel while
    /// its sign-in is open under it.
    fn row_end(&self, entry: &AccountEntry, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key = key_of(entry);
        if self.installing.contains(&key) {
            return div()
                .debug_selector({
                    let key = key.clone();
                    move || format!("first-run-{key}-installing")
                })
                .flex()
                .flex_none()
                .items_center()
                .gap(space::S1_5)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(spinner(SharedString::from(format!("installing-{key}")), IconSize::Nav, c.text_muted))
                .child("Installing…")
                .into_any_element();
        }
        if self.sign_in.as_ref().is_some_and(|(open, _)| *open == key) {
            return Button::new(SharedString::from(format!("first-run-{key}-cancel")), "Cancel").size(ButtonSize::Small).ghost().on_click(cx.listener(|this, _, _, cx| this.close_sign_in(cx))).into_any_element();
        }
        if self.checking.contains(&key) && entry.state != State::SignedIn {
            return div()
                .debug_selector({
                    let key = key.clone();
                    move || format!("first-run-{key}-checking")
                })
                .flex()
                .flex_none()
                .items_center()
                .gap(space::S1_5)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(spinner(SharedString::from(format!("checking-{key}")), IconSize::Nav, c.text_muted))
                .child("Checking…")
                .into_any_element();
        }
        if entry.state == State::SignedIn {
            return div()
                .debug_selector({
                    let key = key.clone();
                    move || format!("first-run-{key}-signed-in")
                })
                .child(Icon::new(IconName::Check).color(c.success))
                .into_any_element();
        }
        match self.offer(entry) {
            Some(action) => Button::new(SharedString::from(format!("first-run-{key}-act")), action.label.clone())
                .size(ButtonSize::Small)
                .on_click(cx.listener(move |this, _, _, cx| this.act(&key, cx)))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// An account's row: its mark, its name, the box's line (a warning where it needs you), what
    /// it offers, and under it its sign-in while that's open, or what went wrong installing it.
    fn account_row(&self, entry: &AccountEntry, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key = key_of(entry);
        let line_color = if entry.state.needs_you() { c.warning } else { c.text_muted };
        let open = self.sign_in.as_ref().filter(|(open, _)| *open == key).map(|(_, sheet)| sheet.clone());
        let problem = self.problems.get(&key).cloned();
        let selector = format!("first-run-{key}");
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .px(space::S4)
                    .py(space::S3)
                    .child(mark(entry.service.as_deref(), &entry.integration.name, cx))
                    .child(two_lines(entry.integration.name.clone(), entry.line.clone(), line_color, cx))
                    .child(self.row_end(entry, cx)),
            )
            .children(open.map(|sheet| div().ml(px(60.)).mr(space::S4).mb(space::S3).p(space::S3).rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).child(sheet)))
            .children(problem.map(|why| {
                let selector = format!("first-run-{key}-problem");
                div().ml(px(60.)).mr(space::S4).mb(space::S3).child(kuvo_ui::Notice::said(selector, kuvo_ui::Tone::Error, why))
            }))
            .into_any_element()
    }

    /// The models that need no account: always there, so nothing has to be signed in to go on.
    fn free_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let free = self.free_models();
        if free.is_empty() {
            return None;
        }
        let names = free.iter().map(|model| model.name.clone()).collect::<Vec<_>>().join(", ");
        Some(
            div()
                .debug_selector(|| "first-run-free".into())
                .flex()
                .items_center()
                .gap(space::S3)
                .px(space::S4)
                .py(space::S3)
                .child(icon_tile(IconName::Sparkle, cx))
                .child(two_lines("Free models", format!("No account needed · {names}"), c.text_muted, cx))
                .child(Icon::new(IconName::Check).color(c.success))
                .into_any_element(),
        )
    }

    /// Why a side of the box couldn't list its accounts just now, in its words alone: the coding
    /// agents restarting, quietly, as they're read again; down, a warning, with the box's Try
    /// Again where it offers one (PROTOCOL.md, "The coding agents' state").
    fn down(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Reading::Ready(accounts) = &self.accounts else { return Vec::new() };
        [&accounts.agents_down, &accounts.engine_down]
            .into_iter()
            .flatten()
            .map(|why| {
                if why.agents_restarting() {
                    return waiting("first-run-restarting", &why.message, cx);
                }
                let again = why.action.clone().map(|action| {
                    Button::new("first-run-down-again", action.label.clone()).size(ButtonSize::Small).disabled(self.starting_agents).on_click(cx.listener(move |this, _, _, cx| this.take_action(action.clone(), cx)))
                });
                let notice = kuvo_ui::Notice::inline("first-run-down", kuvo_ui::Tone::Warning, why.message.clone());
                match again {
                    Some(again) => notice.trailing(again).into_any_element(),
                    None => notice.into_any_element(),
                }
            })
            .collect()
    }

    /// The box's Try Again for its coding agents, then the accounts read again (how they stand now,
    /// whatever it answered).
    fn take_action(&mut self, action: kuvo_box::error::Offered, cx: &mut Context<Self>) {
        self.starting_agents = true;
        cx.notify();
        self.run(
            move |client| client.take_action(&action),
            |this, _, cx| {
                this.starting_agents = false;
                this.read_accounts(cx);
            },
            cx,
        );
    }

    fn agents(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut body = self.down(cx);
        match &self.accounts {
            Reading::NotYet => body.push(waiting("first-run-accounts-reading", "Looking for your coding agents…", cx)),
            Reading::Failed(why) => body.push(self.failed("first-run-accounts-failed", &why.clone(), cx)),
            Reading::Ready(_) => {
                let plans: Vec<AccountEntry> = self.plans().into_iter().cloned().collect();
                let mut rows: Vec<AnyElement> = plans.iter().map(|entry| self.account_row(entry, cx)).collect();
                rows.extend(self.free_row(cx));
                if !rows.is_empty() {
                    body.push(list(rows, cx));
                }
                if !self.keys().is_empty() {
                    // In a row of its own, so the column doesn't stretch it.
                    body.push(div().flex().flex_none().ml(-space::S2).child(Button::new("first-run-keys", "Use an API Key Instead…").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.show_keys(cx)))).into_any_element());
                }
            }
        }
        vec![
            heading("Agents and plans", Some("Sign in to the ones you use. You can change them later in Settings."), cx),
            self.body(body),
            self.foot(true, "Continue", cx),
        ]
    }

    fn keys_step(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let keys: Vec<AccountEntry> = self.keys().into_iter().cloned().collect();
        let rows: Vec<AnyElement> = keys.iter().map(|entry| self.account_row(entry, cx)).collect();
        let mut body = self.down(cx);
        body.push(list(rows, cx));
        vec![heading("API keys", Some(&format!("A key stays on {}.", Self::in_a_sentence(&self.box_name))), cx), self.body(body), self.foot(true, "Done", cx)]
    }

    // MARK: Where to work

    /// A computer to work on, to pick: selected is the theme's own wash.
    fn computer_tile(&self, computer: &Computer, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let selected = if computer.here { self.elsewhere().is_none() } else { self.computer.as_deref() == Some(computer.key.as_str()) };
        let name: SharedString = if computer.here { self.box_name.clone() } else { computer.name.clone().into() };
        let line = if computer.here { computer.system.clone().unwrap_or_else(|| computer.name.clone()) } else { crate::areas::computer_line(computer) };
        let key = computer.key.clone();
        let id = if computer.here { "this".to_owned() } else { computer.key.clone() };
        let selector = format!("first-run-computer-{id}");
        let detail_color = if selected {
            kuvo_ui::theme::ensure_minimum_contrast(c.text_muted, c.surface.blend(c.selected), kuvo_ui::theme::APCA_MUTED)
        } else {
            c.text_muted
        };
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            // Two to a row, where there's more than one.
            .w(gpui::relative(0.5))
            .p(space::S1)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .px(space::S3)
                    .py(space::S3)
                    .rounded(radius::POPOVER)
                    .border_1()
                    .border_color(c.border)
                    .bg(if selected { c.selected } else { c.card })
                    .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
                    .cursor_pointer()
                    .child(computers::tile(computer, px(32.), cx))
                    .child(two_lines(name, line, detail_color, cx))
                    .when(selected, |d| d.child(Icon::new(IconName::Check).color(c.text))),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.pick_computer(&key, cx)))
            .into_any_element()
    }

    /// A place to start in, to pick: a folder, or no project at all.
    fn place_row(&self, id: String, icon: IconName, title: String, detail: String, place: StartIn, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let selected = self.place.as_ref() == Some(&place);
        let row_bg = selected.then(|| c.card.blend(c.selected));
        let icon_color = row_bg.map_or(c.icon, |bg| kuvo_ui::theme::ensure_minimum_contrast(c.icon, bg, kuvo_ui::theme::APCA_FAINT));
        let detail_color = row_bg.map_or(c.text_muted, |bg| kuvo_ui::theme::ensure_minimum_contrast(c.text_muted, bg, kuvo_ui::theme::APCA_MUTED));
        let selector = id.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S3)
            .px(space::S4)
            .py(px(10.))
            .when(selected, |d| d.bg(c.selected))
            .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
            .cursor_pointer()
            .child(Icon::new(icon).color(icon_color))
            .child(two_lines(title, detail, detail_color, cx))
            .when(selected, |d| d.child(Icon::new(IconName::Check).color(c.text)))
            .on_click(cx.listener(move |this, _, _, cx| this.pick_place(place.clone(), cx)))
            .into_any_element()
    }

    fn where_step(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut body = Vec::new();
        // The computers, where there's more than this one to pick from.
        let own: Vec<Computer> = self.own_computers().into_iter().cloned().collect();
        if own.len() > 1 {
            body.push(div().flex().flex_none().flex_wrap().m(-space::S1).children(own.iter().map(|computer| self.computer_tile(computer, cx))).into_any_element());
        }
        if let Some(computer) = self.elsewhere().cloned() {
            // Said plainly: this app shows one computer's box, and switching isn't built yet.
            body.push(
                div()
                    .debug_selector(|| "first-run-elsewhere".into())
                    .flex()
                    .flex_none()
                    .gap(space::S3)
                    .p(space::S4)
                    .rounded(radius::POPOVER)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.card)
                    .child(Icon::new(IconName::Info).color(c.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(format!("Working on {} isn’t in the desktop app yet", computer.name)))
                            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(format!("It stays in your computers, and its sessions keep running there. Pick {} to go on.", self.box_name))),
                    )
                    .into_any_element(),
            );
        } else {
            body.push(label(format!("Folders on {}", Self::in_a_sentence(&self.computer_name())), cx));
            match &self.folders {
                Reading::NotYet => body.push(waiting("first-run-folders-reading", "Looking for your projects…", cx)),
                Reading::Failed(why) => body.push(self.failed("first-run-folders-failed", &why.clone(), cx)),
                Reading::Ready(_) => {}
            }
            let (home, suggested) = match &self.folders {
                Reading::Ready(suggested) => (suggested.home.clone(), suggested.folders.clone()),
                _ => (String::new(), Vec::new()),
            };
            let now = self.now.unwrap_or_else(time::now_ms);
            let mut rows = Vec::new();
            // A folder you chose yourself, first.
            if let Some(path) = self.chosen.clone() {
                rows.push(self.place_row("first-run-folder-chosen".into(), IconName::Folder, name_of(&path), from_home(&path, &home), StartIn::Project(path), cx));
            }
            for (ix, folder) in suggested.iter().enumerate() {
                let path = from_home(&folder.path, &home);
                let detail = match folder.seen {
                    Some(seen) => match time::ago(seen as f64, now).as_str() {
                        "now" => format!("{path} · just now"),
                        ago => format!("{path} · {ago} ago"),
                    },
                    None => path,
                };
                rows.push(self.place_row(format!("first-run-folder-{ix}"), if folder.repository { IconName::Branch } else { IconName::Folder }, folder.name.clone(), detail, StartIn::Project(folder.path.clone()), cx));
            }
            if matches!(self.folders, Reading::Ready(_)) && rows.is_empty() {
                body.push(div().debug_selector(|| "first-run-no-folders".into()).px(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted).child("No projects found here yet. Choose a folder to work in, or start with no project.").into_any_element());
            }
            rows.push(self.place_row("first-run-no-project".into(), IconName::Message, "No project".into(), "Just chat, in no folder".into(), StartIn::Chat, cx));
            body.push(list(rows, cx));
            body.push(div().flex().flex_none().ml(-space::S2).child(Button::new("first-run-choose", "Choose a Folder…").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.browse(None, cx)))).into_any_element());
        }
        vec![heading("Where to work", None, cx), self.body(body), self.foot(true, "Continue", cx)]
    }

    fn browse_step(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let Some((path, listed)) = self.browsing.clone() else { return Vec::new() };
        let home = match &self.folders {
            Reading::Ready(suggested) => suggested.home.clone(),
            _ => String::new(),
        };
        // Up: the folder the box says this one is in; for one it couldn't list, back to where
        // it was opened from.
        let up = match &listed {
            Listed::Ready(folder) => folder.parent.clone().filter(|parent| *parent != folder.path),
            _ => self.browsed_from.clone(),
        };
        let mut body = vec![
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(space::S2)
                .child(
                    Button::icon_only("first-run-up", IconName::ArrowUp, "The folder this is in")
                        .ghost()
                        .size(ButtonSize::Small)
                        .tooltip("The folder this is in")
                        .disabled(up.is_none())
                        .on_click(cx.listener(move |this, _, _, cx| this.browse(up.clone(), cx))),
                )
                .child(Icon::new(IconName::Folder).color(c.icon))
                .child(div().debug_selector(|| "first-run-browse-path".into()).flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(from_home(&path, &home)))
                .into_any_element(),
        ];
        match listed {
            Listed::Reading => body.push(waiting("first-run-browse-reading", "Reading this folder…", cx)),
            Listed::Failed(why) => body.push(kuvo_ui::Notice::said("first-run-browse-failed", kuvo_ui::Tone::Error, why).into_any_element()),
            Listed::Unreadable(unreadable) => body.push(
                div()
                    .debug_selector(|| "first-run-browse-unreadable".into())
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Small).text_color(c.text).child(unreadable.message))
                    .children(unreadable.reason.map(|reason| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(reason)))
                    .into_any_element(),
            ),
            Listed::Ready(folder) if folder.folders.is_empty() => body.push(div().debug_selector(|| "first-run-browse-empty".into()).px(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted).child("No folders in here.").into_any_element()),
            Listed::Ready(folder) => {
                let rows = folder
                    .folders
                    .iter()
                    .enumerate()
                    .map(|(ix, named)| {
                        let inside = named.path.clone();
                        let selector = format!("first-run-browse-{}", named.name);
                        div()
                            .id(("first-run-browse", ix))
                            .debug_selector(move || selector)
                            .flex()
                            .items_center()
                            .gap(space::S3)
                            .px(space::S4)
                            .py(space::S2)
                            .hover(|s| s.bg(c.hover))
                            .cursor_pointer()
                            .child(Icon::new(if named.repository { IconName::Branch } else { IconName::Folder }).color(c.icon))
                            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(named.name.clone()))
                            .child(Icon::new(IconName::ChevronRight).color(c.text_faint))
                            .on_click(cx.listener(move |this, _, _, cx| this.browse(Some(inside.clone()), cx)))
                            .into_any_element()
                    })
                    .collect();
                body.push(list(rows, cx));
            }
        }
        vec![heading("Choose a folder", Some(&format!("On {}.", Self::in_a_sentence(&self.computer_name()))), cx), self.body(body), self.foot(true, "Use This Folder", cx)]
    }

    /// The box is older than this app needs: said in the window's own words, with nothing to go
    /// on to until it has updated.
    fn held(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let (title, next) = held_words(Some(self.box_name.as_ref()), self.client.here());
        vec![
            heading("Welcome to Kuvo", None, cx),
            div()
                .debug_selector(|| "first-run-held".into())
                .flex()
                .flex_none()
                .gap(space::S3)
                .p(space::S4)
                .rounded(radius::POPOVER)
                .border_1()
                .border_color(c.border)
                .bg(c.card)
                .child(Icon::new(IconName::Warning).color(c.warning))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S1).child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(title)).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(next)))
                .into_any_element(),
        ]
    }
}

/// Where you are in the steps: the current one longer.
pub(crate) fn step_dots(at: usize, of: usize, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .debug_selector(|| "first-run-dots".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S1_5)
        .children((0..of).map(|ix| div().h(px(6.)).w(if ix == at { px(16.) } else { px(6.) }).rounded(radius::PILL).bg(if ix == at { c.text } else { c.border_strong })))
        .into_any_element()
}

impl Render for FirstRun {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.wants_focus) {
            window.focus(&self.focus, cx);
        }
        let held = self.client.gate().is_held();
        let card = if held {
            self.held(cx)
        } else {
            match self.step {
                Step::Welcome => self.welcome(cx),
                Step::Import => self.import_step(cx),
                Step::Agents => self.agents(cx),
                Step::Keys => self.keys_step(cx),
                Step::Allow => self.allow_step(cx),
                Step::Where => self.where_step(cx),
                Step::Browse => self.browse_step(cx),
            }
        };
        let allows = self.allows(cx);
        let dot = if held { 0 } else { self.step.dot(allows) };
        framed(card, Some((dot, if allows { 4 } else { 3 })), cx)
            .id("first-run")
            .debug_selector(|| "first-run".into())
            .key_context("FirstRun")
            .track_focus(&self.focus)
            // Return goes on and Escape goes back, unless a field in the card has the keyboard.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !this.focus.is_focused(window) {
                    return;
                }
                match event.keystroke.key.as_str() {
                    // (With a sign-in open under a row, Return isn't the way on: what's typed
                    // there would be lost.)
                    "enter" if !event.keystroke.modifiers.modified() && this.sign_in.is_none() => this.go_on(cx),
                    "escape" => this.go_back(cx),
                    _ => {}
                }
            }))
            .on_action(cx.listener(|_, _: &ToggleAppearance, _, cx| {
                let next = kuvo_ui::Theme::shown(cx).toggled();
                crate::yours::set_theme(next, cx);
            }))
    }
}

/// The first run's frame: the dotted backdrop, the window's own title bar (its buttons, and the
/// window moved by it), one card in the middle, and the steps' dots under it. Setting up this
/// Mac draws in it too ([`crate::launch`]), so the welcome that follows is the same card.
pub(crate) fn card_frame(card: Vec<AnyElement>, dot: usize, cx: &App) -> gpui::Div {
    framed(card, Some((dot, 3)), cx)
}

/// The same frame for a card that isn't one of the first run's steps (a move from an earlier
/// Kuvo Code, ahead of the Welcome): no dots under it.
pub(crate) fn card_alone(card: Vec<AnyElement>, cx: &App) -> gpui::Div {
    framed(card, None, cx)
}

/// `dot`: which of how many dots it's at, under the card (none: no dots).
fn framed(card: Vec<AnyElement>, dot: Option<(usize, usize)>, cx: &App) -> gpui::Div {
    let c = cx.theme().colors.clone();
    let width: Pixels = px(CARD);
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(c.background)
        .text_ui(TypeSize::Small)
        .text_color(c.text)
        .child(backdrop())
        .child(crate::chrome::plain_bar("first-run-title-bar", title_bar::HEIGHT))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(space::S4)
                .px(space::S6)
                .pb(space::S10)
                .child(
                    div()
                        .debug_selector(|| "first-run-card".into())
                        .w_full()
                        .max_w(width)
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap(space::S5)
                        .p(space::S8)
                        .rounded(radius::CARD + px(4.))
                        .bg(c.surface)
                        .border_1()
                        .border_color(c.border)
                        .shadow(cx.theme().elevated_shadow())
                        .children(card),
                )
                .children(dot.map(|(at, of)| step_dots(at, of, cx))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_reads_from_the_home_folder() {
        assert_eq!(from_home("/Users/sam/Projects/api", "/Users/sam"), "~/Projects/api");
        assert_eq!(from_home("/Users/sam", "/Users/sam/"), "~");
        // (Another folder that only starts the same, and one outside it, read whole.)
        assert_eq!(from_home("/Users/samantha/api", "/Users/sam"), "/Users/samantha/api");
        assert_eq!(from_home("/srv/api", "/home/sam"), "/srv/api");
        assert_eq!(from_home("/srv/api", ""), "/srv/api");
    }

    #[test]
    fn a_folders_name_is_the_last_part_of_its_path() {
        assert_eq!(name_of("/Users/sam/Projects/"), "Projects");
    }
}
