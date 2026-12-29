//! The plans as a computer's box knows them, with every install and sign-in under way for them.
//! It's kept once the first minutes have closed: a sign-in still opens its own page as soon as what it
//! needs is here, and the app says what's on its way.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Global, SharedString, Subscription, Task, WeakEntity};
use kuvo_box::BoxClient;
use kuvo_box::accounts::{AccountEntry, Accounts, Action, Installed, NotInstalled, ProgramInstall, Side, State, UsedElsewhere, said};
use kuvo_box::error::{Error, Offered};
use kuvo_box::welcome::{self, Stand};
use kuvo_ui::{Button, icon::Mark};

use crate::launch::HERE_IN_WORDS;
use crate::settings::sign_in::{self, PutAway, SignIn};

/// How far one account's sign-in has got. Each has its own: starting or giving up one leaves the
/// others going.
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
    /// Asked for before the accounts were read: it goes on once they are.
    Unread,
    /// It's here: the sign-in opens as soon as the box offers it.
    Installed,
    /// Another account of an agent signed in to already is being made, to sign in to.
    Adding,
    /// `added`: the account made for it, which goes again unless it's signed in to.
    SignIn { sheet: Entity<SignIn>, added: Option<String>, _watch: [Subscription; 3] },
}

/// The sign-ins of each of your computers, by its key (none: the window's own). Every place that
/// signs in there goes by the same ones, and what's under way goes on once that place has gone.
#[derive(Default)]
struct Everywhere {
    known: HashMap<Option<String>, WeakEntity<SignIns>>,
    under_way: HashMap<Option<String>, Entity<SignIns>>,
}

impl Global for Everywhere {}

/// The sign-ins of the computer `key`, whose box is `client` and which is `name` in a sentence.
pub fn on(key: Option<&str>, name: &str, client: BoxClient, live: bool, cx: &mut App) -> Entity<SignIns> {
    let key = key.map(str::to_owned);
    let known = cx.default_global::<Everywhere>().known.get(&key).and_then(WeakEntity::upgrade);
    // (The window's own computer may be another by now.)
    if let Some(known) = known.filter(|known| key.is_some() || known.read(cx).client.as_ref().is_none_or(|before| before.same_connection(&client))) {
        known.update(cx, |sign_ins, cx| {
            // (One may have been signed in to elsewhere since they were last read.)
            if sign_ins.client.replace(client).is_none() { cx.notify(); }
            sign_ins.read(cx);
        });
        return known;
    }
    let sign_ins = cx.new(|cx| {
        let mut sign_ins = SignIns::new(live, cx);
        sign_ins.place = name.to_owned().into();
        sign_ins.set_up(client, cx);
        sign_ins
    });
    share(key, &sign_ins, cx);
    sign_ins
}

/// The ones of the window's own computer, where any place has them now.
pub fn of_the_window(client: &BoxClient, cx: &mut App) -> Option<Entity<SignIns>> {
    let known = cx.default_global::<Everywhere>().known.get(&None).and_then(WeakEntity::upgrade)?;
    known.read(cx).client.as_ref().is_none_or(|before| before.same_connection(client)).then_some(known)
}

/// These are the ones of the computer `key` from now on.
pub fn share(key: Option<String>, sign_ins: &Entity<SignIns>, cx: &mut App) {
    let everywhere = cx.default_global::<Everywhere>();
    if everywhere.known.get(&key).is_some_and(|known| known.entity_id() == sign_ins.entity_id()) {
        return;
    }
    everywhere.known.insert(key.clone(), sign_ins.downgrade());
    everywhere.under_way.remove(&key);
    let keep = move |sign_ins: Entity<SignIns>, cx: &mut App| {
        let goes_on = sign_ins.read(cx).on_its_way(cx).is_some();
        let everywhere = cx.default_global::<Everywhere>();
        // (Others took their place meanwhile.)
        if everywhere.known.get(&key).is_none_or(|known| known.entity_id() != sign_ins.entity_id()) {
            return;
        }
        if goes_on {
            everywhere.under_way.insert(key.clone(), sign_ins);
        } else {
            everywhere.under_way.remove(&key);
        }
    };
    keep(sign_ins.clone(), cx);
    cx.observe(sign_ins, keep).detach();
}

/// Every computer's start over (each picture begins with none).
#[cfg(feature = "shots")]
pub fn forget_all(cx: &mut App) {
    cx.set_global(Everywhere::default());
}

/// Why an account's last attempt came to nothing: in a few words, and in a sentence that says what
/// to do about it.
#[derive(Clone, Debug, PartialEq)]
struct Stopped {
    short: SharedString,
    why: String,
}

/// One account, as a list draws it.
pub struct Row {
    /// Which it is here ([`key_of`]).
    pub key: SharedString,
    pub id: SharedString,
    pub agent: bool,
    pub name: SharedString,
    /// What runs it.
    pub runs: SharedString,
    pub now: Now,
}

/// How an account stands, and what can be done about it.
#[derive(Clone)]
pub enum Now {
    /// Nobody knows yet.
    Unknown,
    /// Not signed in: what a press does, where this app can do it, and what the box says of it
    /// where there's more to say than that.
    Out { does: Option<&'static str>, says: Option<SharedString> },
    In,
    /// What it needs is being installed.
    Coming { cancels: bool },
    /// Signed in to on a page in the browser, or about to be: what's going on.
    Browser { says: SharedString, cancels: bool },
    /// It wants something here: a code, a key, or which way in.
    Asks { says: SharedString, sheet: Entity<SignIn>, browser: bool },
    /// Why it stopped, in a few words and in a sentence.
    Stopped { short: SharedString, why: String },
}

impl Now {
    /// Whether there's something to press on its tile.
    pub fn takes_press(&self) -> bool {
        match self {
            Now::Unknown | Now::In | Now::Out { does: None, .. } => false,
            Now::Coming { cancels } | Now::Browser { cancels, .. } => *cancels,
            Now::Out { does: Some(_), .. } | Now::Asks { .. } | Now::Stopped { .. } => true,
        }
    }
}

impl Row {
    pub fn mark(&self) -> Mark {
        mark(self.agent, &self.id)
    }

    /// What's under its name.
    pub fn under(&self) -> SharedString {
        match &self.now {
            Now::Coming { cancels: true } => format!("Installing {}…", self.runs).into(),
            Now::Coming { cancels: false } => "Cancelling…".into(),
            Now::Browser { says, .. } | Now::Asks { says, .. } | Now::Out { says: Some(says), .. } => says.clone(),
            Now::Stopped { short, .. } => short.clone(),
            Now::Unknown | Now::In | Now::Out { says: None, .. } => format!("Runs in {}", self.runs).into(),
        }
    }

    fn stand(&self) -> Stand<'_> {
        match &self.now {
            Now::In => Stand::SignedIn,
            Now::Coming { .. } => Stand::Coming,
            Now::Browser { .. } | Now::Asks { browser: true, .. } => Stand::Browser,
            Now::Stopped { why, .. } => Stand::Stopped(why),
            Now::Unknown | Now::Out { .. } | Now::Asks { browser: false, .. } => Stand::SignedOut,
        }
    }
}

/// An account's mark: an agent's own, or its provider's.
pub fn mark(agent: bool, id: &str) -> Mark {
    let service = match id {
        "claude-code" => "claude",
        "codex-cli" => "codex",
        "github-copilot" => "copilot",
        id => id,
    };
    Mark::of_service(service).filter(|_| agent || service == "copilot").unwrap_or_else(|| Mark::opencode_provider(id))
}

/// An account's key here: which side it's on, and its id.
pub fn key(agent: bool, id: &str) -> String {
    format!("{}-{id}", if agent { "agent" } else { "account" })
}

fn key_of(entry: &AccountEntry) -> String {
    key(entry.side == Side::Agents, &entry.integration.id)
}

/// The accounts a list is about, in the box's order.
fn offered(accounts: &Accounts) -> Vec<&AccountEntry> {
    accounts.agents.iter().chain(&accounts.engine).filter(|entry| !entry.added && !entry.removed).collect()
}

/// A maker whose plans come with a key, and each of its plans by the account it is.
pub struct Maker {
    pub id: String,
    pub name: SharedString,
    pub ways: Vec<Way>,
}

pub struct Way {
    pub key: String,
    pub kind: &'static str,
    pub region: Option<String>,
}

/// What isn't a plan's own tile: the makers whose plans come with a key, then every other provider.
#[derive(Default)]
pub struct Keyed {
    pub makers: Vec<Maker>,
    /// Each one's key here, its account and its name.
    pub others: Vec<(String, String, SharedString)>,
}

/// What one of them asks for was put away (Escape in it): the account, by its key.
pub struct CardPutAway(pub String);

pub struct SignIns {
    /// The computer's name, as a sentence has it.
    place: SharedString,
    /// The box, once it has answered.
    client: Option<BoxClient>,
    live: bool,
    /// As last heard.
    accounts: Option<Accounts>,
    /// Why they couldn't be read the last time.
    unread: Option<String>,
    /// Which read is the latest asked for: an older one's answer is dropped.
    asked: u64,
    /// How many times in a row the box said it's still reading its providers.
    providers_tries: u32,
    /// The box's Try Again for its coding agents, while it goes.
    starting_agents: bool,
    /// How many of them were signed in to as they were first known.
    found: Option<usize>,
    /// The accounts just signed in to, until the box has said how they stand now.
    checking: HashSet<String>,
    attempts: HashMap<String, Attempt>,
    stopped: HashMap<String, Stopped>,
    /// What a sign-in drawn here takes the keyboard from, never from another one's field; and
    /// what one asked for somewhere else takes it from there.
    focus: FocusHandle,
    asked_from: HashMap<String, FocusHandle>,
    /// The conversation that goes on with the account, by its key.
    goes_on: HashMap<String, String>,
    /// The free model asked for waits for OpenCode's install too.
    free_comes: bool,
    tasks: Vec<Task<()>>,
}

impl EventEmitter<CardPutAway> for SignIns {}

impl SignIns {
    pub fn new(live: bool, cx: &mut Context<Self>) -> Self {
        Self {
            place: HERE_IN_WORDS.into(),
            client: None,
            live,
            accounts: None,
            unread: None,
            asked: 0,
            providers_tries: 0,
            starting_agents: false,
            found: None,
            checking: HashSet::new(),
            attempts: HashMap::new(),
            stopped: HashMap::new(),
            focus: cx.focus_handle(),
            asked_from: HashMap::new(),
            goes_on: HashMap::new(),
            free_comes: false,
            tasks: Vec::new(),
        }
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    /// The computer's name, as a sentence has it.
    pub fn place(&self) -> &SharedString {
        &self.place
    }

    pub fn free_model_comes(&mut self, comes: bool) {
        self.free_comes = comes;
    }

    /// The box answers: what's signed in to is asked.
    pub fn set_up(&mut self, client: BoxClient, cx: &mut Context<Self>) {
        if self.client.replace(client).is_none() {
            self.read(cx);
            cx.notify();
        }
    }

    /// Runs `work` against the box (in the app off this thread; in tests and shots at once).
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let live = self.live;
        let started = crate::live::run(self, live, cx, move || work(&client), move |this, done, cx| {
            then(this, done, cx);
            cx.notify();
        });
        if let Some(task) = started.into_task() {
            self.tasks.retain(|task| !task.is_ready());
            self.tasks.push(task);
        }
    }

    // MARK: What the box says of them

    pub fn read(&mut self, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        self.asked += 1;
        let asked = self.asked;
        self.run(
            |client| client.sign_in_accounts(),
            move |this, read, cx| {
                // (Asked for again since: the later answer is the one shown.)
                if asked != this.asked {
                    return;
                }
                match read {
                    Ok(accounts) => {
                        (this.accounts, this.unread) = (Some(accounts), None);
                        this.settle(cx);
                    }
                    Err(error) => {
                        let why = said(&error);
                        for key in this.not_begun() {
                            this.attempts.remove(&key);
                            this.stopped.insert(key, Stopped { short: COULDNT.into(), why: why.clone() });
                        }
                        this.unread = Some(why);
                    }
                }
                this.ask_again(cx);
            },
            cx,
        );
    }

    /// Read again a moment on while what the box says will change by itself: its providers still
    /// being read (more slowly each time), its coding agents starting over, or it doesn't answer.
    fn ask_again(&mut self, cx: &mut Context<Self>) {
        let reading = self.accounts.as_ref().is_some_and(Accounts::providers_reading);
        let tries = self.providers_tries;
        self.providers_tries = if reading { tries.saturating_add(1) } else { 0 };
        let again = if reading { Some(kuvo_box::accounts::providers_again(tries)) } else { (self.unread.is_some() || self.restarting()).then_some(Duration::from_secs(5)) };
        let Some(again) = again.filter(|_| self.live) else { return };
        let asked = self.asked;
        self.tasks.push(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(again).await;
            this.update(cx, |this, cx| {
                if asked == this.asked {
                    this.read(cx);
                }
            })
            .ok();
        }));
    }

    /// Those asked for before anything was read.
    fn not_begun(&self) -> Vec<String> {
        self.attempts.iter().filter(|(_, attempt)| matches!(attempt, Attempt::Unread)).map(|(key, _)| key.clone()).collect()
    }

    fn restarting(&self) -> bool {
        self.accounts.as_ref().is_some_and(|accounts| accounts.agents_down.as_ref().is_some_and(kuvo_box::Refusal::agents_restarting))
    }

    /// Whether what was read says how each one stands: not while the box is still finding out.
    pub fn settled(&self) -> bool {
        self.unread.is_none() && !self.restarting() && self.accounts.as_ref().is_some_and(|accounts| !accounts.providers_reading())
    }

    /// The accounts read again: what waited for the box's word goes on by it, or says why it can't.
    /// Nothing goes back to where it was without a reason.
    fn settle(&mut self, cx: &mut Context<Self>) {
        self.find_installs(cx);
        let settled = self.settled();
        for key in self.not_begun() {
            if self.entry(&key).is_some_and(|entry| entry.state != State::Unchecked) || settled {
                self.attempts.remove(&key);
                self.act(&key, cx);
                if !self.in_use(&key) {
                    self.stopped.insert(key, Stopped { short: COULDNT.into(), why: "It can’t be signed in to from here.".into() });
                }
            }
        }
        let installed: Vec<String> = self.attempts.iter().filter(|(_, attempt)| matches!(attempt, Attempt::Installed)).map(|(key, _)| key.clone()).collect();
        for key in installed {
            match self.entry(&key).cloned() {
                Some(entry) if entry.state == State::SignedIn => {
                    self.attempts.remove(&key);
                }
                Some(entry) if self.offer(&entry).is_some_and(|action| action.signs_in()) => self.open_sign_in(&entry, cx),
                _ if !settled => {}
                entry => {
                    self.attempts.remove(&key);
                    let gone = entry.is_some_and(|entry| entry.state == State::NotInstalled);
                    let why = if gone { "The installer finished, but Kuvo can’t find the program." } else { "It installed, but Kuvo can’t start its sign-in yet." };
                    self.stopped.insert(key, Stopped { short: "Couldn’t be started".into(), why: why.into() });
                }
            }
        }
        for key in self.checking.clone() {
            let state = self.entry(&key).map(|entry| entry.state);
            if !settled && state != Some(State::SignedIn) {
                continue;
            }
            self.checking.remove(&key);
            // (Ended, a problem or unchecked: the box's own words say that.)
            if matches!(state, Some(State::SignedOut | State::NotInstalled)) {
                self.stopped.insert(key, Stopped { short: "Still signed out".into(), why: "The sign-in finished, but this account still shows as signed out.".into() });
            }
        }
        let Some(accounts) = &self.accounts else { return };
        let signed_in: Vec<String> = offered(accounts).into_iter().filter(|entry| entry.state == State::SignedIn).map(key_of).collect();
        self.stopped.retain(|key, _| !signed_in.contains(key));
        if settled && self.found.is_none() {
            self.found = Some(self.tiles(cx).iter().filter(|row| matches!(row.now, Now::In)).count());
        }
    }

    /// The installs under way on the box, whoever asked for them and before this window opened too:
    /// each one's own agent waits for it here. One waited for that the box no longer has is over.
    fn find_installs(&mut self, cx: &mut Context<Self>) {
        let Some(accounts) = &self.accounts else { return };
        let programs: Vec<AccountEntry> = offered(accounts).into_iter().filter(|entry| entry.side == Side::Agents && entry.integration.id != welcome::OPENCODE).cloned().collect();
        for program in programs {
            let key = key_of(&program);
            let going = program.program_install() == Some(ProgramInstall::Installing);
            match self.attempts.get(&key) {
                None if going => {
                    self.stopped.remove(&key);
                    self.wait_for_install(key, &program, true, cx);
                }
                Some(Attempt::Installing { found: true, .. }) if !going => {
                    if program.state == State::NotInstalled {
                        self.attempts.remove(&key);
                    } else {
                        self.attempts.insert(key, Attempt::Installed);
                    }
                }
                // (Its box is back, and still at it.)
                Some(Attempt::Installing { found: true, _wait: None, .. }) if going && self.live => self.wait_for_install(key, &program, true, cx),
                _ => {}
            }
        }
        // (What waited for OpenCode as the box went away: asked again, as if pressed.)
        let waits: Vec<(String, String)> = self.attempts.iter()
            .filter_map(|(key, attempt)| match attempt {
                Attempt::Installing { program, found: true, _wait: None, .. } if program == welcome::OPENCODE => Some((key.clone(), program.clone())),
                _ => None,
            })
            .collect();
        for (key, program) in waits {
            let Some(program) = self.accounts.as_ref().and_then(|accounts| accounts.find(Side::Agents, &program)).cloned() else { continue };
            match program.program_install() {
                Some(ProgramInstall::Installing) => self.wait_for_install(key, &program, true, cx),
                _ if program.state == State::NotInstalled => {
                    self.attempts.remove(&key);
                }
                _ => {
                    self.attempts.insert(key, Attempt::Installed);
                }
            }
        }
    }

    // MARK: What's drawn

    fn entry(&self, key: &str) -> Option<&AccountEntry> {
        self.accounts.as_ref()?.agents.iter().chain(&self.accounts.as_ref()?.engine).find(|entry| key_of(entry) == key)
    }

    /// What an account offers: the box's first action that signs in or installs, where this app can
    /// do it from where it runs.
    fn offer(&self, entry: &AccountEntry) -> Option<Action> {
        let here = self.client.as_ref()?.here();
        entry.actions.iter().find(|action| (action.signs_in() || action.id == "install") && action.offered(here)).cloned()
    }

    /// Whether there's a list to show how each plan stands.
    pub fn known(&self) -> bool {
        self.accounts.is_some()
    }

    /// The plans signed in to with an account, each once. Those Kuvo knows of itself are in their
    /// places from the start, with nothing said of how they stand while that isn't known.
    pub fn tiles(&self, cx: &App) -> Vec<Row> {
        let entries = self.accounts.as_ref().map(offered).unwrap_or_default();
        let mut listed: Vec<Row> = welcome::plans(&described(&entries)).tiles.into_iter().map(|tile| self.row(entries[tile.at], tile.name, tile.runs, cx)).collect();
        let mut tiles = Vec::new();
        for (agent, id, name, runs) in welcome::known() {
            let key: SharedString = key(agent, id).into();
            let read = listed.iter().position(|row| row.key == key).map(|at| listed.remove(at));
            tiles.extend(read.or_else(|| self.unread_side(agent).then(|| Row { key, id: id.into(), agent, name: name.into(), runs: runs.into(), now: Now::Unknown })));
        }
        tiles.extend(listed);
        tiles
    }

    /// Whether the coding agents' accounts (`agent`), or OpenCode's, aren't known.
    fn unread_side(&self, agent: bool) -> bool {
        self.accounts.as_ref().is_none_or(|accounts| if agent { accounts.agents_down.is_some() } else { accounts.engine_down.is_some() })
    }

    /// Those you use on your other computers, for a computer without any: every plan where you use
    /// none, or its box is older and never says. None while it isn't known.
    pub fn used_elsewhere(&self, cx: &App) -> Option<Vec<String>> {
        let every = || self.tiles(cx).into_iter().map(|row| row.key.to_string()).collect();
        match &self.accounts.as_ref()?.used_elsewhere {
            UsedElsewhere::Unknown => None,
            UsedElsewhere::These(used) if !used.is_empty() => Some(used.iter().map(|(side, id)| key(*side == Side::Agents, id)).collect()),
            UsedElsewhere::These(_) | UsedElsewhere::Untold => Some(every()),
        }
    }

    /// The computer, where it said it doesn't know that yet and tells what changes.
    pub(super) fn awaits_elsewhere(&self) -> Option<&BoxClient> {
        let unknown = self.accounts.as_ref().is_some_and(|accounts| accounts.used_elsewhere == UsedElsewhere::Unknown);
        self.client.as_ref().filter(|client| unknown && client.streams())
    }

    /// Everything signed in to or going on here, by its key.
    pub fn in_use_now(&self) -> Vec<String> {
        let mut going: Vec<String> = self.attempts.keys().chain(self.stopped.keys()).chain(&self.checking).cloned().collect();
        going.sort_unstable();
        let mut all = self.signed_in();
        going.into_iter().for_each(|key| if !all.contains(&key) { all.push(key) });
        all
    }

    /// The other providers, by who sells their plans.
    pub fn keyed(&self) -> Keyed {
        let Some(accounts) = &self.accounts else { return Keyed::default() };
        let entries = offered(accounts);
        let described = described(&entries);
        let plans = welcome::plans(&described);
        Keyed {
            makers: plans.makers.iter().map(|maker| Maker {
                id: maker.id.to_owned(),
                name: maker.name.to_string().into(),
                ways: maker.ways.iter().map(|way| Way { key: key_of(entries[way.at]), kind: way.kind, region: way.region.map(str::to_owned) }).collect(),
            }).collect(),
            others: plans.others.iter().map(|at| (key_of(entries[*at]), entries[*at].integration.id.clone(), entries[*at].integration.name.clone().into())).collect(),
        }
    }

    /// The account `key`, however it's listed: by its plan's name, where it has a tile.
    pub fn row_of(&self, key: &str, cx: &App) -> Option<Row> {
        let entry = self.entry(key)?;
        let agent = entry.side == Side::Agents;
        let (name, runs) = match welcome::known().find(|(own, id, ..)| (*own, *id) == (agent, entry.integration.id.as_str())) {
            Some((_, _, name, runs)) => (name, runs),
            None => (entry.integration.name.as_str(), if agent { entry.integration.name.as_str() } else { "OpenCode" }),
        };
        Some(self.row(entry, name, runs, cx))
    }

    fn row(&self, entry: &AccountEntry, name: &str, runs: &str, cx: &App) -> Row {
        let key = key_of(entry);
        let now = self.now(&key, entry, cx);
        Row { key: key.into(), id: entry.integration.id.clone().into(), agent: entry.side == Side::Agents, name: name.to_owned().into(), runs: runs.to_owned().into(), now }
    }

    /// What's going on with the account `key`, also before it was read.
    fn going(&self, key: &str, cx: &App) -> Option<Now> {
        Some(match self.attempts.get(key)? {
            Attempt::Installing { cancelling, .. } => Now::Coming { cancels: !cancelling },
            Attempt::Installed | Attempt::Unread => Now::Browser { says: OPENS.into(), cancels: true },
            Attempt::Adding => Now::Browser { says: OPENS.into(), cancels: false },
            Attempt::SignIn { sheet, .. } => under_way(sheet, cx),
        })
    }

    /// How the account `key` stands, whether or not it's among what was read.
    pub fn now_of(&self, key: &str, cx: &App) -> Now {
        let unread = || match self.stopped.get(key) {
            Some(Stopped { short, why }) => Now::Stopped { short: short.clone(), why: why.clone() },
            None => Now::Unknown,
        };
        self.entry(key).map(|entry| self.now(key, entry, cx)).or_else(|| self.going(key, cx)).unwrap_or_else(unread)
    }

    fn now(&self, key: &str, entry: &AccountEntry, cx: &App) -> Now {
        if let Some(going) = self.going(key, cx) {
            return going;
        }
        if entry.state == State::SignedIn {
            return Now::In;
        }
        if self.checking.contains(key) {
            return Now::Browser { says: "Checking the sign-in…".into(), cancels: false };
        }
        let stopped = self.stopped.get(key).cloned().or_else(|| match entry.program_install() {
            Some(ProgramInstall::Failed(why)) => Some(why.into()),
            _ => None,
        });
        if let Some(Stopped { short, why }) = stopped {
            return Now::Stopped { short, why };
        }
        let does = self.offer(entry).map(|_| if entry.plan { "Sign In" } else if entry.ways.primary().any(|way| way.kind == "external") { "Connect" } else { "Add Key" });
        // (Its sign-in ended or couldn't be checked, or there's no way in from here: the box says so.)
        let says = (entry.state.needs_you() || entry.state == State::Unchecked || does.is_none()).then(|| entry.line.clone().into());
        Now::Out { does, says }
    }

    // MARK: What Chief says of them

    /// What Chief says over the plans, and what the way on is called.
    pub fn says(&self, cx: &App) -> welcome::Says {
        let trouble = self.trouble();
        if !self.known() {
            let wants = trouble.is_some();
            return welcome::Says { words: trouble.unwrap_or_else(|| welcome::looking(&self.place)), go: "Skip for Now", enough: false, wants };
        }
        let tiles = self.tiles(cx);
        // (One of the others counts as much, once it's in use or something's going on with it.)
        let keyed = self.keyed();
        let sold = keyed.makers.iter().flat_map(|maker| maker.ways.iter().map(|way| (&way.key, &maker.name)));
        let others: Vec<Row> = keyed.others.iter().map(|(key, _, name)| (key, name)).chain(sold)
            .filter(|(key, _)| self.in_use(key))
            .filter_map(|(key, name)| Some(Row { name: name.clone(), ..self.row_of(key, cx)? }))
            .collect();
        let plans: Vec<(&str, &str, Stand)> = tiles.iter().chain(&others).map(|row| (row.name.as_ref(), row.runs.as_ref(), row.stand())).collect();
        let mut says = welcome::says(&plans, self.found.unwrap_or(usize::MAX), &self.place);
        // (Not every one is known: what isn't there isn't said to be signed out.)
        if let Some(why) = trouble && !says.enough {
            (says.words, says.wants) = (why, true);
        } else if !self.settled() && !says.enough && !says.wants {
            says.words = welcome::looking(&self.place);
        }
        says
    }

    /// How many are signed in to, once it's known.
    pub fn ready(&self) -> Option<usize> {
        self.settled().then(|| self.signed_in().len())
    }

    /// Whether the account `key` is signed in to.
    pub fn is_in(&self, key: &str) -> bool {
        self.entry(key).is_some_and(|entry| entry.state == State::SignedIn)
    }

    /// Whether it is, or something's going on with it.
    pub fn in_use(&self, key: &str) -> bool {
        self.is_in(key) || self.attempts.contains_key(key) || self.stopped.contains_key(key) || self.checking.contains(key)
    }

    /// What the account `key` asks for here is shown again: the keyboard goes to it.
    pub fn take_keyboard(&self, key: &str, cx: &mut Context<Self>) {
        if let Some(Attempt::SignIn { sheet, .. }) = self.attempts.get(key) {
            sheet.update(cx, |sheet, cx| sheet.take_keyboard(cx));
        }
    }

    /// The accounts whose sign-in wants something here, by their key.
    pub fn asking(&self, cx: &App) -> Vec<String> {
        let mut asking: Vec<String> = self.attempts.iter()
            .filter(|(_, attempt)| matches!(attempt, Attempt::SignIn { sheet, .. } if matches!(under_way(sheet, cx), Now::Asks { .. })))
            .map(|(key, _)| key.clone())
            .collect();
        asking.sort_unstable();
        asking
    }

    /// The page a sign-in waits for in the browser, to open again.
    pub fn reopen_page(&self, cx: &App) -> Option<Button> {
        self.attempts.keys().find_map(|key| self.reopen_page_of(key, cx))
    }

    /// The one the sign-in of `key` waits for.
    pub fn reopen_page_of(&self, key: &str, cx: &App) -> Option<Button> {
        let Some(Attempt::SignIn { sheet, .. }) = self.attempts.get(key) else { return None };
        match sheet.read(cx).step() {
            sign_in::Step::Waiting { attempt, .. } if sheet.read(cx).browser_only() => SignIn::reopen_page(attempt),
            _ => None,
        }
    }

    /// The same with, for a page that comes back to another computer through this one, its address
    /// pasted instead.
    pub fn page_buttons_of(&self, key: &str, cx: &App) -> Vec<Button> {
        let page = self.reopen_page_of(key, cx);
        let paste = page.as_ref().and_then(|_| self.sheet_of(key)).filter(|sheet| sheet.read(cx).passes_its_page_on()).cloned().map(|sheet| {
            Button::new("sign-in-paste-instead", "Paste the Address Instead").on_click(move |_, _, cx| sheet.update(cx, |sheet, cx| sheet.paste_instead(cx)))
        });
        paste.into_iter().chain(page).collect()
    }

    /// The sign-in of `key` under way.
    pub fn sheet_of(&self, key: &str) -> Option<&Entity<SignIn>> {
        match self.attempts.get(key) {
            Some(Attempt::SignIn { sheet, .. }) => Some(sheet),
            _ => None,
        }
    }

    /// Why they couldn't be read, or not all of them, in the box's words.
    pub fn trouble(&self) -> Option<String> {
        let accounts = self.accounts.as_ref();
        let down = accounts.and_then(|accounts| accounts.agents_down.as_ref().or(accounts.engine_down.as_ref().filter(|_| !accounts.providers_reading())));
        down.map(|why| why.message.clone()).or_else(|| self.unread.clone())
    }

    /// What can be done about that, where it's what he says: the box's own way, else reading them
    /// again. None while it passes by itself, or is being done.
    pub fn trouble_action(&self, cx: &App) -> Option<SharedString> {
        let why = self.trouble().filter(|_| !self.restarting() && !self.starting_agents)?;
        (self.says(cx).words == why).then(|| self.offered_action().map_or("Try Again".into(), |action| action.label.clone().into()))
    }

    fn offered_action(&self) -> Option<&Offered> {
        let accounts = self.accounts.as_ref()?;
        accounts.agents_down.as_ref().or(accounts.engine_down.as_ref())?.action.as_ref()
    }

    /// The box's Try Again for its coding agents, then all of it read again, whatever it answered.
    pub fn take_trouble_action(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.offered_action().cloned() else { return self.read(cx) };
        self.starting_agents = true;
        cx.notify();
        self.run(
            move |client| client.take_action(&action),
            |this, _, cx| {
                this.starting_agents = false;
                this.read(cx);
            },
            cx,
        );
    }

    /// The agents and providers signed in to, by their key here: what's found to do first goes by
    /// them.
    pub fn signed_in(&self) -> Vec<String> {
        let Some(accounts) = &self.accounts else { return Vec::new() };
        offered(accounts).into_iter().filter(|entry| entry.state == State::SignedIn).map(key_of).collect()
    }

    /// What's still on its way, for a line in the app: a sign-in that wants something of the person
    /// first (`true`), then what's being installed, then a page that's open in the browser.
    pub fn on_its_way(&self, cx: &App) -> Option<(SharedString, bool)> {
        let going: Vec<Row> = self.attempts.keys().filter_map(|key| self.row_of(key, cx)).collect();
        if let Some(row) = going.iter().find(|row| matches!(row.now, Now::Asks { .. })) {
            return Some((format!("Finish signing in to {}", row.name).into(), true));
        }
        let mut comes: Vec<&str> = going.iter().filter(|row| matches!(row.now, Now::Coming { .. })).map(|row| row.runs.as_ref()).collect();
        comes.sort_unstable();
        comes.dedup();
        match comes.as_slice() {
            [] => going.iter().find(|row| matches!(row.now, Now::Browser { .. })).map(|row| (format!("Signing in to {}…", row.name).into(), false)),
            [one] => Some((format!("Installing {one}…").into(), false)),
            [before @ .., last] => Some((format!("Installing {} and {last}…", before.join(", ")).into(), false)),
        }
    }

    // MARK: What's done about one

    /// The same, asked for at another place than the first minutes: what it asks takes the keyboard
    /// from there.
    pub fn act_from(&mut self, key: &str, from: FocusHandle, cx: &mut Context<Self>) {
        self.asked_from.insert(key.to_owned(), from);
        if self.known() {
            return self.act(key, cx);
        }
        self.stopped.remove(key);
        self.attempts.insert(key.to_owned(), Attempt::Unread);
        // (It couldn't be read, or isn't yet: asked at once, not when it would be next.)
        if self.unread.is_some() {
            self.read(cx);
        }
        cx.notify();
    }

    /// `conversation` goes on with the account `key`, once it's signed in to from here.
    pub fn goes_on(&mut self, key: &str, conversation: Option<String>) {
        match conversation {
            Some(conversation) => self.goes_on.insert(key.to_owned(), conversation),
            None => self.goes_on.remove(key),
        };
    }

    /// Signs in to the account `key` itself, whatever was last read of it: a conversation on it was
    /// refused.
    pub fn sign_in_again(&mut self, key: &str, from: FocusHandle, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(key).filter(|entry| entry.state == State::SignedIn).cloned() else { return self.act_from(key, from, cx) };
        self.asked_from.insert(key.to_owned(), from);
        self.drop_attempt(key, cx);
        self.open_sign_in(&entry, cx);
    }

    /// Sign In, Add Key or Try Again on an account: what it needs is installed first where it isn't
    /// here, then its sign-in opens. On one signed in to already, another account beside it.
    pub fn act(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(key).cloned() else { return };
        if entry.state == State::SignedIn {
            return self.add_another(key, &entry, cx);
        }
        if self.offer(&entry).is_none() {
            return;
        }
        self.drop_attempt(key, cx);
        let program = if entry.side == Side::Agents { &entry.integration.id } else { welcome::OPENCODE };
        let program = self.accounts.as_ref().and_then(|accounts| accounts.find(Side::Agents, program));
        // (One on its way already is joined.)
        let comes = |program: &&AccountEntry| self.offer(program).is_some_and(|action| action.id == "install") || program.program_install() == Some(ProgramInstall::Installing);
        match program.filter(comes).cloned() {
            Some(program) => self.wait_for_install(key.to_owned(), &program, false, cx),
            None => self.open_sign_in(&entry, cx),
        }
        cx.notify();
    }

    /// Whose the account `key` is, as its box says it, and how many more of that agent there are.
    pub fn whose(&self, key: &str) -> Option<SharedString> {
        let entry = self.entry(key).filter(|entry| entry.state == State::SignedIn && !entry.line.is_empty())?;
        let is_beside = |other: &&AccountEntry| other.added && other.state == State::SignedIn && other.service.is_some() && other.service == entry.service;
        let more = self.accounts.as_ref()?.agents.iter().filter(is_beside).count();
        Some(if more == 0 { entry.line.clone().into() } else { format!("{} and {more} more", entry.line).into() })
    }

    /// Whether the account `key`, signed in to, can have another beside it from here.
    pub fn takes_another(&self, key: &str) -> bool {
        self.entry(key).is_some_and(|entry| entry.state == State::SignedIn && self.adds(entry))
    }

    fn adds(&self, entry: &AccountEntry) -> bool {
        let here = self.client.as_ref().is_some_and(BoxClient::here);
        entry.side == Side::Agents && entry.actions.iter().any(|action| action.id == "addAnother" && action.offered(here))
    }

    /// Makes another account of an agent and signs in to it. It's told at the first one's place.
    fn add_another(&mut self, key: &str, entry: &AccountEntry, cx: &mut Context<Self>) {
        if !self.adds(entry) {
            return;
        }
        self.drop_attempt(key, cx);
        self.attempts.insert(key.to_owned(), Attempt::Adding);
        let (key, first, name) = (key.to_owned(), entry.integration.id.clone(), entry.integration.name.clone());
        self.run(
            move |client| client.add_agent_account(&first),
            move |this, made, cx| match made {
                Ok(account) => this.open_sign_in_of(key, Side::Agents, account.clone(), name, Some(account), cx),
                Err(error) => {
                    this.attempts.remove(&key);
                    this.stopped.insert(key, Stopped { short: "Couldn’t add another".into(), why: said(&error) });
                }
            },
            cx,
        );
        cx.notify();
    }

    /// An account made for a sign-in that came to nothing goes again.
    fn let_go_of_added(&mut self, added: Option<String>, cx: &mut Context<Self>) {
        let Some(added) = added else { return };
        self.run(move |client| client.remove_unfinished_agent_account(&added).ok(), |this, _, cx| this.read(cx), cx);
    }

    /// Waits for `program`'s install on the box, then for the sign-in of the account `key`: one
    /// asked for now, or (`found`) one the box said is under way.
    fn wait_for_install(&mut self, key: String, program: &AccountEntry, found: bool, cx: &mut Context<Self>) {
        let (account, name) = (program.integration.id.clone(), program.integration.name.clone());
        // (Without a live box nothing can wait: what it says next settles one on its way.)
        let settles = !self.live && (found || program.program_install() == Some(ProgramInstall::Installing));
        let waits_for = |found| Attempt::Installing { program: account.clone(), _wait: None, found, cancelling: false };
        self.attempts.insert(key.clone(), waits_for(found || settles));
        let lost = waits_for(true);
        if settles {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        let waits = key.clone();
        // (Another's, given up, may still be stopping: this would join that one, and end with it.)
        let again = program.clone();
        let joins_stopping = self.attempts.iter().any(|(other, attempt)| *other != key && matches!(attempt, Attempt::Installing { program, cancelling: true, .. } if *program == account));
        let task = crate::live::run(self, self.live, cx,
            move || if found { client.join_agent_install(&account) } else { client.install_agent(&account) },
            move |this, done, cx| {
                this.attempts.remove(&key);
                if joins_stopping && matches!(&done, Ok(done) if done.cancelled) {
                    return this.wait_for_install(key, &again, false, cx);
                }
                match done {
                    Ok(done) if done.installed => {
                        this.attempts.insert(key, Attempt::Installed);
                    }
                    Ok(done) if done.cancelled => {}
                    Ok(done) => {
                        this.stopped.insert(key, not_installed(done, &name));
                    }
                    // (The box went away meanwhile. Whether it still goes on is asked until it says.)
                    Err(Error::Unreachable(_) | Error::NotRunning(_)) if this.live => {
                        this.attempts.insert(key, lost);
                    }
                    Err(error) => {
                        this.stopped.insert(key, Stopped { short: welcome::stopped(None).into(), why: format!("Couldn’t install {name}. {}", said(&error)) });
                    }
                }
                // (However it was answered, the box says whether it's still going.)
                this.read(cx);
                cx.notify();
            },
        ).into_task();
        // (Without a live box it has finished by now.)
        if let Some(Attempt::Installing { _wait, .. }) = self.attempts.get_mut(&waits)
            && task.is_some()
        {
            *_wait = task;
        }
    }

    /// Starts an account's sign-in, beside any other under way: in the browser by itself, or with
    /// what it asks for drawn here.
    fn open_sign_in(&mut self, entry: &AccountEntry, cx: &mut Context<Self>) {
        self.open_sign_in_of(key_of(entry), entry.side, entry.integration.id.clone(), entry.integration.name.clone(), None, cx);
    }

    /// The sign-in of `account`, told at the place of `key`.
    fn open_sign_in_of(&mut self, key: String, side: Side, account: String, name: String, added: Option<String>, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        self.stopped.remove(&key);
        let focus = self.asked_from.get(&key).unwrap_or(&self.focus).clone();
        let goes_on = self.goes_on.get(&key).cloned();
        let sheet = cx.new(|cx| SignIn::new(client, self.live, side, &account, &name, focus, cx).goes_on(goes_on));
        let away = key.clone();
        let watch = [
            // Signed in: its own row says so (the accounts are read again as it closes).
            cx.observe(&sheet, |_: &mut Self, sheet, cx| {
                cx.notify();
                if sheet.read(cx).step() == &sign_in::Step::Done {
                    sheet.update(cx, |sheet, cx| sheet.close(cx));
                }
            }),
            cx.subscribe(&sheet, |this: &mut Self, sheet, closed: &sign_in::Closed, cx| {
                let key = this.attempts.iter().find(|(_, attempt)| matches!(attempt, Attempt::SignIn { sheet: own, .. } if *own == sheet)).map(|(key, _)| key.clone());
                if let Some(key) = key {
                    let ended = this.attempts.remove(&key);
                    if closed.signed_in {
                        this.checking.insert(key);
                    } else if let Some(Attempt::SignIn { added: Some(added), .. }) = ended {
                        return this.let_go_of_added(Some(added), cx);
                    }
                }
                // However it ended (a key may have gone in as it closed): read again.
                this.read(cx);
                cx.notify();
            }),
            cx.subscribe(&sheet, move |_, _, _: &PutAway, cx| cx.emit(CardPutAway(away.clone()))),
        ];
        sheet.update(cx, |sheet, cx| sheet.start(cx));
        self.attempts.insert(key, Attempt::SignIn { sheet, added, _watch: watch });
        cx.notify();
    }

    /// An account's Cancel: its sign-in given up, or the install it waits for stopped on the box,
    /// unless another account here, or the free model, waits for the same one.
    pub fn cancel(&mut self, key: &str, cx: &mut Context<Self>) {
        let waits_for = |attempt: &Attempt| match attempt {
            Attempt::Installing { program, .. } => Some(program.clone()),
            _ => None,
        };
        let program = self.attempts.get(key).and_then(waits_for);
        let shared = program.is_some() && (self.attempts.iter().any(|(other, attempt)| other != key && waits_for(attempt) == program)
            || self.free_comes && program.as_deref() == Some(welcome::OPENCODE));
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
                this.read(cx);
            },
            cx,
        );
        cx.notify();
    }

    /// Another of a maker's plans or regions instead: what was asked of the first goes, and an
    /// install both need goes on for the second.
    pub fn instead(&mut self, was: &str, key: &str, from: FocusHandle, cx: &mut Context<Self>) {
        if let Some(Attempt::Installing { .. }) = self.attempts.get(was) && let Some(attempt) = self.attempts.remove(was) {
            // (Its answer goes to the first's key: asked for again, the box joins the two.)
            drop(attempt);
            self.act_from(key, from, cx);
            return;
        }
        self.drop_attempt(was, cx);
        self.act_from(key, from, cx);
    }

    /// Whether something else here waits for what runs OpenCode's providers: a free model given up
    /// leaves its install going then.
    pub fn waits_for_opencode(&self) -> bool {
        self.attempts.values().any(|attempt| matches!(attempt, Attempt::Installing { program, .. } if program == welcome::OPENCODE))
    }

    /// Nothing waits for one account any more, or signs in to it; nor is anything said of an
    /// earlier try.
    fn drop_attempt(&mut self, key: &str, cx: &mut Context<Self>) {
        self.stopped.remove(key);
        if let Some(Attempt::SignIn { sheet, added, _watch }) = self.attempts.remove(key) {
            drop(_watch);
            sheet.update(cx, |sheet, cx| sheet.close(cx));
            self.let_go_of_added(added, cx);
            // (A key may have gone in as it closed.)
            self.read(cx);
        }
        cx.notify();
    }

    /// As its agent's installer runs (shots, which run no clock).
    #[cfg(feature = "stand-in")]
    pub fn show_installing(&mut self, key: &str, cx: &mut Context<Self>) {
        let program = key.strip_prefix("agent-").unwrap_or(welcome::OPENCODE).to_owned();
        self.attempts.insert(key.to_owned(), Attempt::Installing { program, _wait: None, found: false, cancelling: false });
        cx.notify();
    }
}

const OPENS: &str = "Opening your browser…";
const COULDNT: &str = "Couldn’t sign in";

/// A sign-in under way: what goes on in the browser, or what it wants here.
fn under_way(sheet: &Entity<SignIn>, cx: &App) -> Now {
    use sign_in::Step;
    let sign_in = sheet.read(cx);
    let browser = |says: SharedString| Now::Browser { says, cancels: true };
    let asks = |says: &'static str, browser: bool| Now::Asks { says: says.into(), sheet: sheet.clone(), browser };
    match sign_in.step() {
        Step::Loading | Step::Working(_) | Step::Done => browser(OPENS.into()),
        Step::Choose => asks("Pick a way to sign in", false),
        Step::Form(_) => asks("It asks for a little more", false),
        Step::Key(_) => asks("Add its key", false),
        Step::Failed(why) => Now::Stopped { short: COULDNT.into(), why: why.clone() },
        Step::Waiting { .. } if sign_in.browser_only() => browser("Finish in your browser".into()),
        Step::Waiting { .. } if sign_in.pastes() => asks("Waiting for its code", true),
        Step::Waiting { attempt, status } => {
            let code = attempt.user_code.is_some() || status.as_ref().is_some_and(|status| status.user_code.is_some());
            if code {
                return asks("Enter the code on its page", true);
            }
            // (Its page isn't there yet: what it's waiting for, as the box says it.)
            let going = status.as_ref().and_then(|status| status.message.clone()).filter(|words| !words.trim().is_empty());
            browser(going.map_or(OPENS.into(), SharedString::from))
        }
    }
}

impl From<NotInstalled> for Stopped {
    fn from(why: NotInstalled) -> Self {
        Self { short: welcome::stopped(why.reason.as_deref()).into(), why: why.message }
    }
}

fn not_installed(done: Installed, name: &str) -> Stopped {
    Stopped { short: welcome::stopped(done.reason.as_deref()).into(), why: done.message.unwrap_or_else(|| format!("Couldn’t install {name}.")) }
}

fn described<'a>(entries: &[&'a AccountEntry]) -> Vec<welcome::Account<'a>> {
    entries.iter().map(|entry| welcome::Account { agent: entry.side == Side::Agents, id: &entry.integration.id, name: &entry.integration.name, plan: entry.plan }).collect()
}
