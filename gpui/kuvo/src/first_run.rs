//! Welcome shows the box's accounts in one list. Install and sign-in stay on the
//! chosen row. Only macOS permissions, where needed, come before Chief.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::accounts::{AccountEntry, Accounts, ProgramInstall, Side, State, said};
use kuvo_box::bot_import::{Asked, Choice, Preview, Run, RunBotState, RunFrame, RunState, Standing};
use kuvo_box::follow::{Follow, Followed};
use kuvo_box::welcome::{self, Placement};
use kuvo_ui::{
    ActiveTheme, AvatarFrame, Button, ButtonSize, Icon, IconName, IconSize, ListRow, RowSpacing, StyledType, TypeSize,
    icon::Mark,
    backdrop::backdrop,
    small::{Switch, spinner},
    theme::{radius, space},
};

use crate::areas::Reading;
use crate::join_setup::{JoinEvent, JoinSetup};
use crate::settings::sign_in::{self, SignIn};
use crate::workspace::{BoxState, held_words};
use crate::{ToggleAppearance, title_bar};

/// How wide its card is, where the window has the room.
const CARD: f32 = 560.;

/// Which card shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Welcome,
    /// Bringing bots over from another app inside the Welcome card (09b–09d).
    Import,
    /// Accounts that take a key or the computer’s credentials.
    Keys,
    /// What macOS must allow the program this Mac's agents run under, each with its own Open
    /// System Settings; only where this Mac's Kuvo says one isn't allowed yet.
    Allow,
}

impl Step {
    /// Which of the dots it's at.
    fn dot(self) -> usize {
        match self {
            Step::Welcome | Step::Import | Step::Keys => 0,
            Step::Allow => 1,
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

/// The workspace can open once the last step finishes.
pub struct Finished;

/// How far one account's button has got. Each account has its own, and its own Cancel: starting
/// or giving up one leaves the others going, and so does moving to another step.
enum Attempt {
    /// The box installs `program`. The install is the box's: this only waits for it.
    Installing {
        program: String,
        _wait: Option<Task<()>>,
        /// Found under way in what the box said, so what it says next settles it too.
        found: bool,
        /// Cancel was pressed, and the box is stopping it.
        cancelling: bool,
    },
    /// Installed: its sign-in opens as soon as the box's accounts offer it.
    Installed,
    SignIn { sheet: Entity<SignIn>, _watch: [Subscription; 2] },
}

impl Attempt {
    fn sheet(&self) -> Option<&Entity<SignIn>> {
        match self {
            Attempt::SignIn { sheet, .. } => Some(sheet),
            Attempt::Installing { .. } | Attempt::Installed => None,
        }
    }
}

pub struct FirstRun {
    client: BoxClient,
    live: bool,
    step: Step,
    join: Option<Entity<JoinSetup>>,
    box_state: BoxState,
    box_name: SharedString,
    /// This computer in its box's words, as last read (`kuvo/info`'s `thisComputer`): its row's
    /// words while its Kuvo starts or if it couldn't.
    this_computer: Option<kuvo_box::info::ThisComputer>,
    accounts: Reading<Accounts>,
    more: bool,
    /// Which read of the accounts is the latest asked for: an older one's answer is dropped.
    accounts_asked: u64,
    /// How many times in a row the box said it's still reading its providers.
    providers_tries: u32,
    /// The box's Try Again for its coding agents, while it goes.
    starting_agents: bool,
    /// The accounts just signed in to, until the box has said how they stand now.
    checking: HashSet<String>,
    /// The installs and sign-ins under way in place, by their account's key.
    attempts: HashMap<String, Attempt>,
    /// Why an account's last attempt came to nothing, said in its row until it's tried again.
    problems: HashMap<String, String>,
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
    /// Setup is over: what's under way goes on, and nothing more opens here.
    left: bool,
    /// A sign-in was just opened by its button: the keyboard is its own, whatever had it.
    pressed: bool,
    scroll: ScrollHandle,
    tasks: Vec<Task<()>>,
    _permissions: Option<Subscription>,
}

impl EventEmitter<Finished> for FirstRun {}
impl EventEmitter<TryAgain> for FirstRun {}

/// An account's key in this view: which side it's on, and its id.
fn key_of(entry: &AccountEntry) -> String {
    format!("{}-{}", if entry.side == Side::Agents { "agent" } else { "account" }, entry.integration.id)
}

impl FirstRun {
    pub fn new(client: BoxClient, live: bool, box_state: BoxState, box_name: SharedString, this_computer: Option<kuvo_box::info::ThisComputer>, cx: &mut Context<Self>) -> FirstRun {
        let mut run = FirstRun {
            client,
            live,
            step: Step::Welcome,
            join: None,
            box_state,
            box_name,
            this_computer,
            accounts: Reading::NotYet,
            more: false,
            accounts_asked: 0,
            providers_tries: 0,
            starting_agents: false,
            checking: HashSet::new(),
            attempts: HashMap::new(),
            problems: HashMap::new(),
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
            left: false,
            pressed: false,
            scroll: ScrollHandle::new(),
            tasks: Vec::new(),
            _permissions: None,
        };
        run.read(cx);
        run
    }

    /// A final step when this Mac needs permissions.
    pub fn set_permissions(&mut self, permissions: Entity<crate::permissions::HeadsUp>, cx: &mut Context<Self>) {
        self._permissions = Some(cx.observe(&permissions, |_, _, cx| cx.notify()));
        self.permissions = Some(permissions);
    }

    /// Whether the permissions' step is one of the steps: shown already, or this Mac's Kuvo says
    /// something isn't allowed yet.
    fn allows(&self, cx: &App) -> bool {
        self.allow_shown || self.permissions.as_ref().is_some_and(|permissions| permissions.read(cx).asks())
    }

    /// What macOS allows this Mac's agents, as the step reads it.
    pub fn permissions(&self) -> Option<&Entity<crate::permissions::HeadsUp>> {
        self.permissions.as_ref()
    }

    // MARK: What it shows, for the window and for tests

    pub fn step(&self) -> Step {
        self.step
    }

    /// This computer's row appears only while starting or if it couldn't start.
    pub fn computer_row(&self) -> Option<ComputerRow> {
        let words = self.this_computer.as_ref();
        Some(match &self.box_state {
            BoxState::Connected => return None,
            BoxState::Connecting => ComputerRow::Starting(words.map_or_else(|| format!("{} · Starting…", self.box_name), |words| words.starting.clone()).into()),
            BoxState::Unreachable(why) => ComputerRow::Failed { title: words.map_or_else(|| self.box_name.to_string(), |words| words.failed.clone()).into(), why: why.clone().into() },
            BoxState::Held => ComputerRow::Held(self.box_name.clone()),
        })
    }

    /// An account's sign-in under way in place (by its key).
    pub fn sign_in(&self, key: &str) -> Option<&Entity<SignIn>> {
        self.attempts.get(key)?.sheet()
    }

    /// How the box stands with this window, and its name, as the window says them.
    pub fn set_box(&mut self, state: BoxState, name: SharedString, this_computer: Option<kuvo_box::info::ThisComputer>, cx: &mut Context<Self>) {
        let reached = self.box_state != BoxState::Connected && state == BoxState::Connected;
        if self.box_state != state || self.box_name != name || (this_computer.is_some() && self.this_computer != this_computer) {
            self.box_state = state;
            self.box_name = name;
            self.this_computer = this_computer.or(self.this_computer.take());
            cx.notify();
        }
        // Reached (again, or let go by its update): what it couldn't say before is asked now.
        if reached {
            self.accounts = Reading::NotYet;
            self.read(cx);
        } else if self.box_state != BoxState::Connected && !self.attempts.is_empty() {
            let cut_off = format!("Kuvo lost touch with {} before this finished.", Self::in_a_sentence(&self.box_name));
            for key in self.attempts.keys().cloned().collect::<Vec<_>>() {
                self.drop_attempt(&key, cx);
                self.problems.insert(key, cut_off.clone());
            }
        }
    }

    /// Runs `work` against the box (in the app off this thread; in tests and shots at once).
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut FirstRun, T, &mut Context<FirstRun>) + 'static, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            move || work(&client),
            move |this, done, cx| {
                then(this, done, cx);
                cx.notify();
            },
        );
        if let Some(task) = started.into_task() {
            self.tasks.retain(|task| !task.is_ready());
            self.tasks.push(task);
        }
    }

    /// Reads everything the steps draw from the box.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.read_accounts(cx);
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
        self.show(Step::Welcome, cx);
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
            kuvo_ui::Card::new().selector("first-run-import").dense().child(
            div()
                .flex()
                .items_start()
                .gap(space::S3)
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
                ),
            )
            .into_any_element(),
        )
    }

    fn read_accounts(&mut self, cx: &mut Context<Self>) {
        self.accounts_asked += 1;
        let asked = self.accounts_asked;
        self.run(
            |client| client.sign_in_accounts(),
            move |this, read, cx| {
                // (Unless they've been asked for again since: the later answer is the one shown.)
                if asked != this.accounts_asked {
                    return;
                }
                this.accounts = match read {
                    Ok(accounts) => Reading::Ready(accounts),
                    Err(error) => Reading::Failed(said(&error)),
                };
                this.ask_again(cx);
                this.settle(cx);
            },
            cx,
        );
    }

    /// Whether the accounts as read can say how each one stands: not while they couldn't be read,
    /// nor while the box's coding agents restart or its providers are still being read. They're
    /// read again then.
    fn accounts_settled(&self) -> bool {
        matches!(&self.accounts, Reading::Ready(accounts)
            if !accounts.providers_reading() && !accounts.agents_down.as_ref().is_some_and(kuvo_box::Refusal::agents_restarting))
    }

    /// The accounts read again: what waited for the box's word goes on by it, or its row says why
    /// it can't. Nothing goes back to its button without a reason.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let settled = self.accounts_settled();
        self.find_installs(cx);
        self.open_installed(cx);
        let installed: Vec<String> = self.attempts.iter().filter(|(_, attempt)| matches!(attempt, Attempt::Installed)).map(|(key, _)| key.clone()).collect();
        for key in installed {
            let entry = self.entry(&key).cloned();
            match entry {
                Some(entry) if entry.state == State::SignedIn => {
                    self.attempts.remove(&key);
                }
                // (It opens once its row is in view.)
                Some(entry) if self.offer(&entry).is_some_and(|action| action.signs_in()) => {}
                _ if !settled => {}
                entry => {
                    self.attempts.remove(&key);
                    let why = entry.filter(|entry| entry.state == State::NotInstalled).map_or("It installed, but Kuvo can’t start its sign-in yet.", |_| "The installer finished, but Kuvo can’t find the program.");
                    self.problems.insert(key, why.into());
                }
            }
        }
        for key in self.checking.clone() {
            let state = self.entry(&key).map(|entry| entry.state);
            if !settled && state != Some(State::SignedIn) {
                continue;
            }
            self.checking.remove(&key);
            // (Ended, a problem or unchecked: its row says that in the box's words.)
            if matches!(state, Some(State::SignedOut | State::NotInstalled)) {
                self.problems.insert(key, "The sign-in finished, but this account still shows as signed out.".into());
            }
        }
        let Reading::Ready(accounts) = &self.accounts else { return };
        for entry in accounts.agents.iter().chain(&accounts.engine).filter(|entry| entry.state == State::SignedIn) {
            self.problems.remove(&key_of(entry));
        }
    }

    /// The installs under way on the box, whoever asked for them and before this window opened too:
    /// each one's row waits for it here. One waited for that the box no longer has is over.
    fn find_installs(&mut self, cx: &mut Context<Self>) {
        let Reading::Ready(accounts) = &self.accounts else { return };
        let programs: Vec<(String, AccountEntry)> = accounts.agents.iter()
            .filter(|entry| entry.side == Side::Agents && welcome::row(true, &entry.integration.id, &entry.integration.name, entry.plan).is_some())
            .map(|entry| (key_of(entry), entry.clone()))
            .collect();
        for (key, program) in programs {
            let going = program.program_install() == Some(ProgramInstall::Installing);
            match self.attempts.get(&key) {
                None if going => {
                    self.problems.remove(&key);
                    self.wait_for_install(key, &program, true, cx);
                }
                Some(Attempt::Installing { found: true, .. }) if !going => {
                    if program.state == State::NotInstalled {
                        self.attempts.remove(&key);
                    } else {
                        self.attempts.insert(key, Attempt::Installed);
                    }
                }
                _ => {}
            }
        }
    }

    /// Opens the sign-in of each account just installed, where its row is in view: nothing takes the
    /// browser forward while someone looks at another step.
    fn open_installed(&mut self, cx: &mut Context<Self>) {
        let ready: Vec<AccountEntry> = self.attempts.iter()
            .filter(|(_, attempt)| matches!(attempt, Attempt::Installed))
            .filter_map(|(key, _)| self.entry(key))
            .filter(|entry| entry.state != State::SignedIn && self.in_view(entry) && self.offer(entry).is_some_and(|action| action.signs_in()))
            .cloned()
            .collect();
        for entry in ready {
            self.open_sign_in(&entry, false, cx);
        }
    }

    /// Whether the step shown has this account's row.
    fn in_view(&self, entry: &AccountEntry) -> bool {
        let Some(row) = welcome::row(entry.side == Side::Agents, &entry.integration.id, &entry.integration.name, entry.plan) else { return false };
        !self.left && self.join.is_none() && self.step == if row.placement == Placement::Keys { Step::Keys } else { Step::Welcome }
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
                    this.read_accounts(cx);
                }
            })
            .ok();
        }));
    }

    fn rows(&self) -> Vec<(&AccountEntry, welcome::Row<'_>)> {
        let Reading::Ready(accounts) = &self.accounts else { return Vec::new() };
        let mut rows: Vec<_> = accounts.agents.iter().chain(&accounts.engine)
            .filter(|entry| !entry.added && !entry.removed)
            .filter_map(|entry| welcome::row(entry.side == Side::Agents, &entry.integration.id, &entry.integration.name, entry.plan).map(|row| (entry, row)))
            .collect();
        rows.sort_by_key(|(_, row)| row.placement);
        rows
    }

    fn keys(&self) -> Vec<&AccountEntry> {
        self.rows().into_iter().filter(|(_, row)| row.placement == Placement::Keys).map(|(entry, _)| entry).collect()
    }

    /// Whether an install or a sign-in is still going (one that failed only waits to be tried again).
    pub fn under_way(&self, cx: &App) -> bool {
        self.attempts.values().any(|attempt| attempt.sheet().is_none_or(|sheet| !matches!(sheet.read(cx).step(), sign_in::Step::Failed(_))))
    }

    pub fn toggle_more(&mut self, cx: &mut Context<Self>) {
        self.more = !self.more;
        cx.notify();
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
            Step::Welcome => self.box_state == BoxState::Connected,
            Step::Import => match &self.import_run {
                Some(run) => run.state != RunState::Running,
                None => !self.import_picked.is_empty() && !self.import_starting,
            },
            Step::Keys => true,
            // (Once nothing is asked about: else Not Now is the way on.)
            Step::Allow => !self.permissions.as_ref().is_some_and(|permissions| permissions.read(cx).asks()),
        }
    }

    // MARK: Moving through it

    fn show(&mut self, step: Step, cx: &mut Context<Self>) {
        self.step = step;
        self.allow_shown |= step == Step::Allow;
        self.wants_focus = true;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        // (What went on meanwhile shows as it stands, and goes on from there.)
        if matches!(step, Step::Welcome | Step::Keys) {
            self.open_installed(cx);
            self.read_accounts(cx);
        }
        cx.notify();
    }

    /// Setup is over, and the window opens: what's under way goes on.
    fn finish(&mut self, cx: &mut Context<Self>) {
        self.left = true;
        cx.emit(Finished);
    }

    /// The step's way on (its button, or Return).
    pub fn go_on(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_on(cx) {
            return;
        }
        match self.step {
            Step::Import => match &self.import_run {
                Some(run) if run.state != RunState::Running => self.finish_import(cx),
                Some(_) => {}
                None => self.start_import(cx),
            },
            Step::Welcome => self.leave_accounts(cx),
            Step::Allow => self.finish(cx),
            Step::Keys => self.show(Step::Welcome, cx),
        }
    }

    fn leave_accounts(&mut self, cx: &mut Context<Self>) {
        if self.allows(cx) {
            self.show(Step::Allow, cx);
        } else {
            self.finish(cx);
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
            Step::Keys => self.show(Step::Welcome, cx),
            Step::Allow => self.show(Step::Welcome, cx),
        }
    }

    /// Put off the outstanding permissions and finish setup.
    pub fn not_now(&mut self, cx: &mut Context<Self>) {
        if self.step != Step::Allow {
            return;
        }
        if let Some(permissions) = self.permissions.clone() {
            permissions.update(cx, |permissions, cx| permissions.not_now(cx));
        }
        self.finish(cx);
    }

    /// Join your setup, once it's open.
    pub fn join_form(&self) -> Option<&Entity<JoinSetup>> {
        self.join.as_ref()
    }

    pub fn join_setup(&mut self, cx: &mut Context<Self>) {
        let form = cx.new(|cx| JoinSetup::new(self.client.clone(), self.live, cx));
        cx.subscribe(&form, |this, _, event, cx| {
            this.join = None;
            this.wants_focus = true;
            match event {
                JoinEvent::Back => {
                    this.open_installed(cx);
                    cx.notify();
                }
                JoinEvent::ShowComputers => this.leave_accounts(cx),
            }
        }).detach();
        self.join = Some(form);
        cx.notify();
    }

    pub fn show_keys(&mut self, cx: &mut Context<Self>) {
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
        if self.offer(&entry).is_none() { return; }
        self.drop_attempt(key, cx);
        let Some(row) = welcome::row(entry.side == Side::Agents, &entry.integration.id, &entry.integration.name, entry.plan) else { return };
        let Reading::Ready(accounts) = &self.accounts else { return };
        if let Some(program) = accounts.find(Side::Agents, row.program).filter(|program| self.offer(program).is_some_and(|action| action.id == "install")).cloned() {
            self.wait_for_install(key.to_owned(), &program, false, cx);
        } else {
            self.open_sign_in(&entry, true, cx);
        }
        cx.notify();
    }

    /// Waits for `program`'s install on the box, then for its sign-in: one asked for now, or (`found`)
    /// one the box said is under way.
    fn wait_for_install(&mut self, key: String, program: &AccountEntry, found: bool, cx: &mut Context<Self>) {
        let account = program.integration.id.clone();
        let name = program.integration.name.clone();
        self.attempts.insert(key.clone(), Attempt::Installing { program: account.clone(), _wait: None, found, cancelling: false });
        // (Without a live box nothing can wait: what it says next settles it.)
        if found && !self.live {
            return;
        }
        let client = self.client.clone();
        let waits = key.clone();
        let task = crate::live::run(self, self.live, cx,
            move || if found { client.join_agent_install(&account) } else { client.install_agent(&account) },
            move |this, done, cx| {
                this.attempts.remove(&key);
                match done {
                    Ok(installed) if installed.installed => {
                        this.attempts.insert(key, Attempt::Installed);
                    }
                    Ok(installed) if installed.cancelled => {}
                    Ok(installed) => {
                        this.problems.insert(key, installed.message.unwrap_or_else(|| format!("Couldn’t install {name}.")));
                    }
                    Err(error) => {
                        this.problems.insert(key, format!("Couldn’t install {name}. {}", said(&error)));
                    }
                }
                // (However it was answered, the box says whether it's still going.)
                this.read_accounts(cx);
                cx.notify();
            }
        ).into_task();
        // (Without a live box it has finished by now.)
        if let Some(Attempt::Installing { _wait, .. }) = self.attempts.get_mut(&waits)
            && task.is_some()
        {
            *_wait = task;
        }
    }

    /// Opens an account's sign-in under its row, beside any other under way. `pressed`: by its
    /// button, so it gets the keyboard even from a field another one has in use.
    fn open_sign_in(&mut self, entry: &AccountEntry, pressed: bool, cx: &mut Context<Self>) {
        let key = key_of(entry);
        self.problems.remove(&key);
        self.pressed |= pressed;
        // (Opened after its install: the button that had the keyboard is gone.)
        self.wants_focus = true;
        let base = self.focus.clone();
        let sheet = cx.new(|cx| SignIn::new(self.client.clone(), self.live, entry.side, &entry.integration.id, &entry.integration.name, cx).in_place(base));
        let watch = [
            // Signed in: its row says so (the accounts are read again as it closes).
            cx.observe(&sheet, |_: &mut FirstRun, sheet, cx| {
                cx.notify();
                if sheet.read(cx).step() == &sign_in::Step::Done {
                    sheet.update(cx, |sheet, cx| sheet.close(cx));
                }
            }),
            cx.subscribe(&sheet, |this: &mut FirstRun, sheet, closed: &sign_in::Closed, cx| {
                let key = this.attempts.iter().find(|(_, attempt)| attempt.sheet() == Some(&sheet)).map(|(key, _)| key.clone());
                if let Some(key) = key {
                    this.attempts.remove(&key);
                    this.wants_focus = true;
                    // Signed in: its row waits for the box's word on it, offering nothing.
                    if closed.signed_in {
                        this.checking.insert(key);
                    }
                }
                // However it ended (a key may have gone in as it closed): read again.
                this.read_accounts(cx);
                cx.notify();
            }),
        ];
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        self.attempts.insert(key, Attempt::SignIn { sheet, _watch: watch });
        cx.notify();
    }

    /// Draws an account as its agent's installer runs (shots, which run no clock).
    #[cfg(feature = "stand-in")]
    pub fn show_installing(&mut self, key: &str, cx: &mut Context<Self>) {
        self.attempts.insert(key.to_owned(), Attempt::Installing { program: key.trim_start_matches("agent-").to_owned(), _wait: None, found: false, cancelling: false });
        cx.notify();
    }

    #[cfg(feature = "stand-in")]
    pub fn agent_problem(&self, id: &str) -> Option<&str> {
        self.problems.get(&format!("agent-{id}")).map(String::as_str)
    }

    /// An account's Cancel: its sign-in given up, or the install it waits for stopped on the box,
    /// unless another account here waits for the same one.
    pub fn close_attempt(&mut self, key: &str, cx: &mut Context<Self>) {
        let waits_for = |attempt: &Attempt| match attempt {
            Attempt::Installing { program, .. } => Some(program.clone()),
            _ => None,
        };
        let program = self.attempts.get(key).and_then(waits_for);
        let shared = program.is_some() && self.attempts.iter().any(|(other, attempt)| other != key && waits_for(attempt) == program);
        let Some(program) = program.filter(|_| !shared) else { return self.drop_attempt(key, cx) };
        if let Some(Attempt::Installing { cancelling, .. }) = self.attempts.get_mut(key) {
            *cancelling = true;
        }
        let key = key.to_owned();
        self.run(
            move |client| client.cancel_agent_install(&program),
            move |this, _, cx| {
                // (An older box can't stop it: it's no longer waited for.)
                if matches!(this.attempts.get(&key), Some(Attempt::Installing { cancelling: true, .. })) {
                    this.drop_attempt(&key, cx);
                }
                this.read_accounts(cx);
            },
            cx,
        );
        cx.notify();
    }

    /// No longer waits for one account's install, or gives its sign-in up, with what was said of an
    /// earlier one.
    fn drop_attempt(&mut self, key: &str, cx: &mut Context<Self>) {
        self.problems.remove(key);
        if let Some(Attempt::SignIn { sheet, _watch }) = self.attempts.remove(key) {
            drop(_watch);
            self.wants_focus = true;
            sheet.update(cx, |sheet, cx| sheet.close(cx));
        }
        cx.notify();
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
}

impl Focusable for FirstRun {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

// MARK: Drawing

/// A round tile with an icon, where a row has no mark of its own.
pub(crate) fn icon_tile(icon: IconName, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    kuvo_ui::AvatarFrame::new(kuvo_ui::AvatarSize::XLarge).edge().child(Icon::new(icon).color(c.icon)).into_any_element()
}

/// Rows in a list, divided by hairlines.
pub(crate) fn list(rows: Vec<AnyElement>, _cx: &App) -> AnyElement {
    kuvo_ui::Card::new().flush_with_inset(space::S4).flex_none().children(rows).into_any_element()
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

/// A line saying what's being waited for.
fn waiting(id: &'static str, words: &str, _cx: &App) -> AnyElement {
    kuvo_ui::LoadingLabel::new(id, words.to_owned()).compact().into_any_element()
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
        kuvo_ui::CouldntLoad::new(id, why.to_owned()).on_retry(cx.listener(|this, _, _, cx| this.read(cx))).into_any_element()
    }

    /// Back on the left, the step's way on at the right.
    fn keys_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = Button::new("first-run-next", "Done").size(ButtonSize::Medium).disabled(!self.can_go_on(cx)).on_click(cx.listener(|this, _, _, cx| this.go_on(cx)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .pt(space::S1)
            .child(Button::new("first-run-back", "Back").icon(IconName::ArrowLeft).ghost().on_click(cx.listener(|this, _, _, cx| this.go_back(cx))))
            .child(div().flex_1())
            .gap(space::S2)
            .child(Button::new("first-run-skip", "Skip for now").ghost().quiet().size(ButtonSize::Row)
                .on_click(cx.listener(|this, _, _, cx| this.leave_accounts(cx))))
            .child(button.primary().shortcut("↵"))
            .into_any_element()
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
                            RunBotState::Imported | RunBotState::Updated => kuvo_ui::StatusMark::done().into_any_element(),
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
                                    .child(kuvo_ui::StatusMark::failed())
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
                        .child(kuvo_ui::ListHeader::new(SharedString::from(format!("first-run-run-group-{}", group.name)), group.name.clone()))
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
                            .child(kuvo_ui::ListHeader::new(SharedString::from(format!("first-run-group-{heading}")), heading))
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
        let mut body = Vec::new();
        let mut keys = false;
        let mut signed_in = false;
        if let Some(row) = self.computer_row() {
            body.push(list(vec![self.computer_row_drawn(row, cx)], cx));
        } else {
            body.extend(self.down(cx));
            match &self.accounts {
                Reading::NotYet => body.push(waiting("first-run-accounts-reading", "Checking accounts…", cx)),
                Reading::Failed(why) => body.push(self.failed("first-run-accounts-failed", why, cx)),
                Reading::Ready(_) => {
                    let rows = self.rows();
                    keys = rows.iter().any(|(_, row)| row.placement == Placement::Keys);
                    signed_in = rows.iter().any(|(entry, _)| entry.state == State::SignedIn);
                    // (One under way stays in view, folded or not.)
                    let folds = |entry: &AccountEntry, row: &welcome::Row| matches!(row.placement, Placement::More(_)) && (self.more || !self.attempts.contains_key(&key_of(entry)));
                    let more: Vec<_> = rows.iter().filter(|(entry, row)| folds(entry, row)).map(|(_, row)| row.name).collect();
                    let mut shown = rows.iter().filter(|(entry, row)| match row.placement {
                        Placement::First(_) => true,
                        Placement::More(_) => self.more || !folds(entry, row),
                        Placement::Keys => false,
                    }).peekable();
                    let mut list = div().flex().flex_col().flex_none().debug_selector(|| "first-run-accounts".into());
                    let mut first = true;
                    while let Some((entry, row)) = shown.next() {
                        list = list.child(self.account_row(entry, row.name, cx).in_card(first, shown.peek().is_none() && more.is_empty()));
                        first = false;
                    }
                    if !more.is_empty() {
                        let chevron = if self.more { IconName::ChevronUp } else { IconName::ChevronDown };
                        let mut fold = ListRow::new("first-run-more", if self.more { "Show less" } else { "More" })
                            .selector("first-run-more")
                            .start_slot(div().w(space::S5).flex().justify_center().child(Icon::new(chevron).color(cx.theme().colors.icon)))
                            .spacing(RowSpacing::Dense)
                            .in_card(first, true)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_more(cx)));
                        if !self.more {
                            let mut preview = more[..more.len().min(4)].join(", ");
                            if more.len() > 4 {
                                preview.push('…');
                            }
                            fold = fold.description(preview);
                        }
                        list = list.child(fold);
                    }
                    body.push(list.into_any_element());
                }
            }
        }
        body.extend(self.import_offer(cx));
        let actions = || div().flex().items_center().gap(space::S1);
        let footer = actions().flex_wrap().flex_none().justify_between().ml(-space::S2)
            .child(actions()
                .when(keys, |d| d.child(Button::new("first-run-keys", "Use an API key").icon(IconName::Key).ghost().size(ButtonSize::Row)
                    .on_click(cx.listener(|this, _, _, cx| this.show_keys(cx)))))
                .child(Button::new("first-run-join", "Join Your Computers").icon(IconName::Link).ghost().size(ButtonSize::Row)
                    .disabled(!self.can_go_on(cx)).on_click(cx.listener(|this, _, _, cx| this.join_setup(cx)))))
            .child(actions().ml_auto()
                .child(Button::new("first-run-next", "Skip for now").ghost().quiet().size(ButtonSize::Row).disabled(!self.can_go_on(cx))
                    .on_click(cx.listener(|this, _, _, cx| this.go_on(cx))))
                .when(signed_in && !self.under_way(cx), |d| d.child(Button::new("first-run-continue", "Continue").primary().shortcut("↵")
                    .on_click(cx.listener(|this, _, _, cx| this.go_on(cx))))));
        vec![heading("Welcome to Kuvo", Some("Sign in with an account you already use."), cx), self.body(body), footer.into_any_element()]
    }

    fn account_row(&self, entry: &AccountEntry, name: &str, cx: &mut Context<Self>) -> ListRow {
        let c = cx.theme().colors.clone();
        let key = key_of(entry);
        let mark = match entry.integration.id.as_str() {
            "codex-cli" => Mark::opencode_provider("openai"),
            id if entry.side == Side::Engine && id != "github-copilot" => Mark::opencode_provider(id),
            id => entry.service.as_deref().and_then(Mark::of_service).unwrap_or_else(|| Mark::opencode_provider(id)),
        };
        let selector = format!("first-run-{key}");
        let mut row = ListRow::new(SharedString::from(selector.clone()), name.to_owned())
            .selector(selector)
            .start_slot(AvatarFrame::new(space::S5).child(mark.size(space::S5)))
            .spacing(RowSpacing::Dense);
        if let Some(sheet) = self.sign_in(&key) {
            let cancel = self.cancel(&key, cx);
            let sign_in = sheet.read(cx);
            return match sign_in.step() {
                sign_in::Step::Failed(why) => row
                    .description_element(div().debug_selector(|| "sign-in-failure".into()).text_ui(TypeSize::Small).text_color(c.danger).child(why.clone()))
                    .end_slot(Button::new("sign-in-again", "Try Again").size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.act(&key, cx)))),
                sign_in::Step::Working(_) | sign_in::Step::Loading => row.title_extra(spinner("sign-in-loading", IconSize::Nav, c.icon)).end_slot(cancel),
                sign_in::Step::Waiting { attempt, .. } if sign_in.browser_only() => {
                    row.title_extra(spinner("sign-in-waiting", IconSize::Nav, c.icon))
                        .description("Finish in your browser.")
                        .when_some(SignIn::reopen_page(attempt), |row, reopen| row.end_slot(reopen))
                        .end_slot(cancel)
                }
                sign_in::Step::Waiting { attempt, .. } if attempt.user_code.is_some() => row
                    .title_extra(spinner("sign-in-waiting", IconSize::Nav, c.icon))
                    .end_slot(cancel).leads(sheet.clone(), space::S5),
                // Keep the full controls for pasted returns, keys and method choices.
                _ => row.end_slot(cancel).leads(sheet.clone(), space::S5),
            };
        }
        if let Some(why) = self.problem(&key, entry) {
            let problem = format!("first-run-{key}-problem");
            row = row.description_element(div().debug_selector(move || problem).text_ui(TypeSize::Small).text_color(c.danger).child(why));
        } else if entry.state.needs_you() || entry.state == State::Unchecked || self.step == Step::Keys || (entry.state != State::SignedIn && self.offer(entry).is_none()) {
            row = row.description(entry.line.clone());
        }
        row.end_slot(self.row_end(entry, cx))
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
            // (Couldn't start: the shared state, in the box's words, its Try Again reaching it again.)
            ComputerRow::Failed { title, why } => {
                return div()
                    .px(space::S4)
                    .child(kuvo_ui::CouldntLoad::new("first-run-computer-failed", title).icon(IconName::Computer).then(why).on_retry(cx.listener(|_, _, _, cx| cx.emit(TryAgain))))
                    .into_any_element();
            }
            ComputerRow::Held(name) => ("first-run-computer-held", two_lines(name, "Needs an update", c.warning_text, cx), Icon::new(IconName::Warning).color(c.warning).into_any_element()),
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

    /// Why an account's last attempt came to nothing: as it went here, else as the box says of an
    /// install nobody here waited for.
    fn problem(&self, key: &str, entry: &AccountEntry) -> Option<String> {
        self.problems.get(key).cloned().or_else(|| match entry.program_install() {
            Some(ProgramInstall::Failed { message }) => Some(message),
            _ => None,
        })
    }

    /// An account's own Cancel: the others go on.
    fn cancel(&self, key: &str, cx: &mut Context<Self>) -> Button {
        let gives_up = key.to_owned();
        Button::new(format!("first-run-{key}-cancel"), "Cancel").size(ButtonSize::Small).ghost().quiet()
            .on_click(cx.listener(move |this, _, _, cx| this.close_attempt(&gives_up, cx)))
    }

    fn row_end(&self, entry: &AccountEntry, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key = key_of(entry);
        if let Some(Attempt::Installing { cancelling, .. }) = self.attempts.get(&key) {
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
                .child(self.cancel(&key, cx).disabled(*cancelling))
                .into_any_element();
        }
        let installed = matches!(self.attempts.get(&key), Some(Attempt::Installed));
        if (self.checking.contains(&key) || installed) && entry.state != State::SignedIn {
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
                // (Signed in already, there's nothing left to give up.)
                .when(installed, |d| d.child(self.cancel(&key, cx)))
                .into_any_element();
        }
        if entry.state == State::SignedIn {
            return div()
                .debug_selector({
                    let key = key.clone();
                    move || format!("first-run-{key}-signed-in")
                })
                .flex().items_center().gap(space::S2).text_color(c.text_muted)
                .child(Icon::new(IconName::Check).size(IconSize::Medium).color(c.success))
                .child("Signed in")
                .into_any_element();
        }
        match self.offer(entry) {
            Some(_) => Button::new(SharedString::from(format!("first-run-{key}-act")), if self.problem(&key, entry).is_some() { "Try Again" } else if entry.plan { "Sign In" } else if entry.ways.primary().any(|way| way.kind == "external") { "Connect" } else { "Add Key" })
                .size(ButtonSize::Small)
                .on_click(cx.listener(move |this, _, _, cx| this.act(&key, cx)))
                .into_any_element(),
            None => div().into_any_element(),
        }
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

    fn keys_step(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut body = self.down(cx);
        match &self.accounts {
            Reading::NotYet => body.push(waiting("first-run-accounts-reading", "Checking accounts…", cx)),
            Reading::Failed(why) => body.push(self.failed("first-run-accounts-failed", why, cx)),
            Reading::Ready(_) => {
                let keys = self.keys();
                let rows = keys.iter().enumerate().map(|(i, entry)| self.account_row(entry, &entry.integration.name, cx).in_card(i == 0, i + 1 == keys.len()));
                body.push(div().flex().flex_col().flex_none().children(rows).into_any_element());
            }
        }
        vec![heading("API keys", Some(&format!("A key stays on {}.", Self::in_a_sentence(&self.box_name))), cx), self.body(body), self.keys_footer(cx)]
    }

    /// The box is older than this app needs: said in the window's own words, with nothing to go
    /// on to until it has updated.
    fn held(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (title, next) = held_words(Some(self.box_name.as_ref()), self.client.here());
        vec![
            heading("Welcome to Kuvo", None, cx),
            div().flex_none().child(kuvo_ui::Notice::inline("first-run-held", kuvo_ui::Tone::Warning, title).detail(next).callout()).into_any_element(),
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
        // (Not from a field another account's sign-in has in use, unless a button was pressed.)
        let pressed = std::mem::take(&mut self.pressed);
        let wanted = std::mem::take(&mut self.wants_focus);
        if pressed || wanted && !self.attempts.values().filter_map(Attempt::sheet).any(|sheet| sheet.read(cx).has_keyboard(window, cx)) {
            window.focus(&self.focus, cx);
        }
        let held = self.client.gate().is_held();
        if !held && let Some(form) = &self.join {
            return div().id("first-run").size_full().flex().flex_col().bg(cx.theme().colors.background)
                .child(crate::chrome::plain_bar("first-run-title-bar", title_bar::HEIGHT))
                .child(div().flex_1().min_h_0().child(form.clone()));
        }
        let card = if held {
            self.held(cx)
        } else {
            match self.step {
                Step::Welcome => self.welcome(cx),
                Step::Import => self.import_step(cx),
                Step::Keys => self.keys_step(cx),
                Step::Allow => self.allow_step(cx),
            }
        };
        let allows = self.allows(cx);
        let dot = if held { 0 } else { self.step.dot() };
        framed(card, allows.then_some((dot, 2)), cx)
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
                    "enter" if !event.keystroke.modifiers.modified() && !this.under_way(cx) => this.go_on(cx),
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
    framed(card, Some((dot, 2)), cx)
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
