//! Desktop controls for Move to Computer. A workspace asks the computer that owns the item.

use std::{cell::RefCell, collections::{HashMap, HashSet}, rc::{Rc, Weak}, time::Duration};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, Render, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::models::Side;
use kuvo_box::moves::{Along, BY_SESSION, BY_SETTINGS, Beside, Companions, Kind, Leaving, Moves, Moving, Place, Places, Receipt, Stays, Taking, Target, TheirFiles};
use kuvo_box::{
    BoxClient, Error,
    bots::Elsewhere,
    follow::{Follow, Followed},
};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, IconName, StyledType, TextRole,
    menu::{Menu, MenuEntry, MenuItem, PopoverMenu, PopoverMenuHandle},
    theme::space,
};

use crate::plan_list::sign_ins::{self, Now, SignIns};
use crate::settings::page::sheet;

/// After how long a check says that it goes on: a quick one is over before it's read.
const SLOW_CHECK: Duration = Duration::from_secs(1);

/// How soon this computer is asked again how a trip that only just started stands, and how often:
/// why it can't go is known then.
const SOON: Duration = Duration::from_millis(500);
const SOON_TIMES: usize = 4;

pub struct MoveFinished(pub Target);

/// The session's agent isn't signed in where it goes: the plans there first, over the app.
pub struct SignInFirst {
    pub target: Target,
    /// The computer, by its key and its name.
    pub computer: String,
    pub place: String,
    /// The account to sign in to, by its key among the sign-ins there and its name.
    pub key: String,
    pub account: String,
    pub home: bool,
}

/// It's signed in there now, and the trip goes on: the plans opened for it can go.
pub struct SignedInThere;

pub struct OpenMoved {
    pub computer: String,
    pub target: Target,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RemoteSource {
    key: String,
    name: String,
}

impl RemoteSource {
    pub(crate) fn session(on: &kuvo_box::sessions::OnComputer) -> Self {
        Self { key: on.id.clone(), name: on.name.clone() }
    }

    pub(crate) fn of(bot: &Elsewhere) -> Option<Self> {
        (!bot.unlisted && !bot.computer_key.is_empty()).then(|| Self {
            key: bot.computer_key.clone(),
            name: crate::bots::computer_name(&bot.computer).to_owned(),
        })
    }
}

/// Keep the source of the choice through the request, receipt and any retry.
#[derive(Clone)]
pub(crate) struct Choice {
    client: BoxClient,
    target: Target,
    place: Place,
    /// A session in a project: what it leaves with, and what of that is ticked.
    project: Option<Leaving>,
    pub(crate) ticks: Ticks,
    /// Picked while the computer it's on sleeps: whether it can go, and what's asked first, is said
    /// from what's kept here. That computer says it itself once it's up.
    unasked: bool,
}

/// What goes along with a project's session or a bot, as it's ticked so far.
#[derive(Clone)]
pub(crate) struct Ticks {
    pub(crate) others: bool,
    /// A bot's sessions.
    pub(crate) sessions: bool,
    pub(crate) env: bool,
    /// Those left out because they can't go.
    without: HashSet<String>,
    /// Its settings files, or a bot's sessions, aren't those asked about before.
    pub(crate) changed: bool,
}

impl Default for Ticks {
    fn default() -> Self {
        Self { others: true, sessions: false, env: false, without: HashSet::new(), changed: false }
    }
}

impl Choice {
    pub(crate) fn target(&self) -> &Target {
        &self.target
    }

    pub(crate) fn place(&self) -> &Place {
        &self.place
    }

    pub(crate) fn project(&self) -> Option<&Leaving> {
        self.project.as_ref()
    }

    /// The others at work in the folder, which can go along.
    pub(crate) fn working(&self) -> impl Iterator<Item = &Beside> {
        self.project.iter().flat_map(|project| &project.sessions).filter(|other| other.working && !self.ticks.without.contains(&other.id))
    }

    /// The commands that stop as it leaves with those ticked.
    pub(crate) fn stops(&self) -> impl Iterator<Item = &str> {
        self.project.iter().flat_map(|project| &project.stops).filter(|stop| stop.session == self.target.id || self.ticks.others && self.working().any(|other| other.id == stop.session)).map(|stop| stop.command.as_str())
    }

    /// Whether something goes along that can be ticked.
    pub(crate) fn has_ticks(&self) -> bool {
        self.working().next().is_some() || self.project.as_ref().is_some_and(|project| project.env.is_some())
    }

    /// Whether it's asked about before it leaves: there's something to choose, or something stops.
    pub(crate) fn asks(&self) -> bool {
        self.has_ticks() || self.stops().next().is_some()
    }

    /// The other sessions that go.
    fn going(&self) -> impl Iterator<Item = &Beside> {
        // (Coming home, those that rest in that folder come too: it goes with its files.)
        let goes = |other: &&Beside| if other.working { self.ticks.others } else { self.place.home };
        self.project.iter().flat_map(|project| &project.sessions).filter(|other| !self.ticks.without.contains(&other.id)).filter(goes)
    }

    fn along(&self) -> Option<Along> {
        let env = self.project.as_ref()?.env.as_ref();
        Some(Along {
            with: self.going().map(|other| other.id.clone()).collect(),
            env: env.map(|_| self.ticks.env),
            env_files: env.map(|env| env.files.clone()).filter(|_| self.ticks.env).unwrap_or_default(),
            env_identity: env.and_then(|env| env.identity.clone()),
        })
    }

    /// A bot's sessions where it is (none: it has none, or they can't be taken there).
    pub(crate) fn companions(&self) -> Option<&Companions> {
        self.place.companions.as_ref().filter(|companions| companions.count > 0)
    }

    /// Those that go with it, where that's ticked and any can.
    fn taking(&self) -> Option<Taking> {
        let companions = self.companions().filter(|companions| self.ticks.sessions && companions.can_go() > 0)?;
        let settings = companions.settings.iter().filter(|_| self.ticks.env).map(|of| of.id.clone()).collect();
        Some(Taking { sessions: companions.revision.clone(), settings })
    }

    /// The same for its place as it's said now. (A yes to a bot's sessions' settings files is for
    /// those and no others.)
    fn at(self, place: Place) -> Self {
        let same = self.project.is_some() || their_files(&place) == their_files(&self.place);
        let ticks = Ticks { env: self.ticks.env && same, changed: false, ..self.ticks };
        Self { place, ticks, ..self }
    }

    /// The same, asked once more as its own computer says it, with a word where the sessions ticked
    /// aren't those it has. (Settings files it can only name now are new, not changed: their own box
    /// says so.)
    fn asked_again(self, place: Place) -> Self {
        let changed = self.taking().is_some_and(|taking| match (place.companions.as_ref(), self.companions()) {
            (Some(now), Some(was)) if now.count > 0 => {
                let only_files = was.settings.is_empty() && !now.settings.is_empty() && (now.count, now.staying_count) == (was.count, was.staying_count);
                now.revision != taking.sessions && !only_files
            }
            _ => true,
        });
        let mut asked = self.at(place);
        asked.ticks.changed = changed;
        asked
    }

    /// Whether `now`, as its own computer asks it, comes to what was confirmed. (Ticked sessions are
    /// the very ones: as many others in their place aren't what was agreed to.)
    fn same_question(&self, now: &Place) -> bool {
        let message = |place: &Place| place.confirm.as_ref().map(|confirm| confirm.message.clone());
        let sessions = match (now.companions.as_ref().filter(|now| now.count > 0), self.companions()) {
            (Some(now), Some(was)) => !self.ticks.sessions || now.revision == was.revision,
            (Some(_), None) => false,
            (None, _) => self.taking().is_none(),
        };
        message(now) == message(&self.place) && sessions
    }

    /// The same as its computer says it now. Whether that has to be asked about: there's something
    /// to choose that nobody was shown.
    fn renewed(self, place: Place, project: Option<Leaving>) -> (Self, bool) {
        let Some(project) = project.filter(|_| self.project.is_some()) else { return (self.at(place), false) };
        let before = self.project.as_ref().and_then(|before| before.env.as_ref());
        let changed = project.env.is_some() && project.env.as_ref() != before;
        let more = project.sessions.iter().any(|other| other.working && !self.ticks.without.contains(&other.id) && !self.working().any(|known| known.id == other.id));
        let ticks = if changed { Ticks { env: false, changed: before.is_some(), ..self.ticks } } else { self.ticks };
        (Self { place, project: Some(project), ticks, ..self }, changed || more)
    }
}

/// The sign-in a trip waits for, at the computer it goes to.
struct SigningIn {
    choice: Choice,
    /// The account, by its key among the sign-ins there, and its name.
    key: String,
    account: String,
    sign_ins: Option<Entity<SignIns>>,
    /// The plans are open for it, over the app.
    listed: bool,
    /// It was seen signed out, or being signed in to.
    was_out: bool,
    _watch: Option<Subscription>,
}

pub(crate) enum Notice {
    Done {
        moved: Moving,
        target: Target,
        title: Option<String>,
        message: String,
        note: Option<String>,
        stays: Option<Stays>,
    },
    Tracking {
        target: Target,
        message: &'static str,
    },
    Failed {
        choice: Choice,
        title: Option<String>,
        message: String,
        /// The session that can't go, where it's about one of those going along.
        who: Option<String>,
    },
}

impl Notice {
    pub(crate) fn target(&self) -> &Target {
        match self {
            Self::Done { target, .. } | Self::Tracking { target, .. } => target,
            Self::Failed { choice, .. } => &choice.target,
        }
    }
}

pub struct MovesView {
    client: BoxClient,
    live: bool,
    said: Moves,
    pending: HashMap<Target, Option<Moving>>,
    /// What's said of one only just asked for while a computer is woken for it.
    waking: HashMap<Target, String>,
    confirm: Option<Choice>,
    /// The confirm was closed by its move being under way: what's focused next.
    refocus: Option<FocusHandle>,
    asking: HashMap<Target, Choice>,
    signing_in: HashMap<Target, SigningIn>,
    /// What this window took along with its files: said over its conversation while that's open.
    trips: HashMap<Target, Choice>,
    canceling: HashSet<Target>,
    /// The checks under way: whether each takes long enough to say so.
    checks: HashMap<Target, (bool, Task<()>)>,
    open: Option<Target>,
    notices: Vec<Notice>,
    focus: FocusHandle,
    return_to: Option<FocusHandle>,
    settings_menu: PopoverMenuHandle,
    _follow: Option<Follow<Followed<Moves>>>,
    retrying: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<OpenMoved> for MovesView {}
impl EventEmitter<MoveFinished> for MovesView {}
impl EventEmitter<SignInFirst> for MovesView {}
impl EventEmitter<SignedInThere> for MovesView {}

/// What stands over the computers a thing can go to.
#[derive(Clone)]
enum Heading {
    /// The computer it's on, in Settings.
    Lives(String),
    /// The same, as Runs on says it, and this window's own computer by its key, which it calls
    /// "This Mac".
    RunsOn(String, Option<String>),
}

impl MovesView {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            client,
            live,
            said: Moves::default(),
            pending: HashMap::new(),
            waking: HashMap::new(),
            confirm: None,
            refocus: None,
            asking: HashMap::new(),
            signing_in: HashMap::new(),
            trips: HashMap::new(),
            canceling: HashSet::new(),
            checks: HashMap::new(),
            open: None,
            notices: Vec::new(),
            focus: cx.focus_handle(),
            return_to: None,
            settings_menu: PopoverMenuHandle::default(),
            _follow: None,
            retrying: None,
            _tasks: Vec::new(),
        };
        if live {
            let follow = view.client.follow_moves();
            let updates = follow.updates().clone();
            view._tasks.push(cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if let Followed::Now(said) = update
                        && this.update(cx, |view, cx| view.take(said, cx)).is_err()
                    {
                        break;
                    }
                }
            }));
            view._follow = Some(follow);
        } else if let Ok(said) = view.client.moves() {
            view.said = said;
        }
        view
    }

    fn take(&mut self, said: Moves, cx: &mut Context<Self>) {
        if self.said != said {
            self.said = said;
            cx.notify();
        }
    }

    pub fn busy(&self, target: &Target) -> bool {
        self.pending.contains_key(target) || self.moving(target).is_some()
    }

    pub fn moving(&self, target: &Target) -> Option<&Moving> {
        self.pending
            .get(target)
            .and_then(Option::as_ref)
            .or_else(|| self.said.of(target))
    }

    fn tracking_unavailable(&self, target: &Target) -> bool {
        self.notices
            .iter()
            .any(|notice| matches!(notice, Notice::Tracking { target: item, .. } if item == target))
    }

    pub(crate) fn row_status_words(&self, target: &Target) -> Option<&str> {
        if self.tracking_unavailable(target) {
            return Some("Move status unavailable");
        }
        if let Some(moving) = self.moving(target) {
            return Some(moving.progress.as_deref().unwrap_or("Moving…"));
        }
        self.pending.contains_key(target).then(|| self.waking.get(target).map_or("Starting the move…", String::as_str))
    }

    /// The computer woken for `target`'s move, in words, until its move is under way.
    pub(crate) fn waking_words(&self, target: &Target) -> Option<&str> {
        self.pending.get(target).filter(|moving| moving.is_none()).and_then(|_| self.waking.get(target)).map(String::as_str)
    }

    /// The bots whose computer is being woken for their move.
    pub(crate) fn waking_bots(&self) -> HashSet<String> {
        self.waking.keys().filter(|target| target.kind == Kind::Bot && self.waking_words(target).is_some()).map(|target| target.id.clone()).collect()
    }

    /// Whether the move of `target` that's still told of ends at `computer`: listed there, it has
    /// arrived.
    pub(crate) fn arrived(&self, target: &Target, computer: Option<&RemoteSource>) -> bool {
        computer.is_some_and(|computer| self.moving(target).is_some_and(|moving| moving.to == computer.key))
    }

    pub fn row_status(&self, target: &Target, cx: &App) -> Option<AnyElement> {
        if !self.tracking_unavailable(target) {
            if self.trip_under_way(target).is_some() {
                return None;
            }
            if let Some(moving) = self.moving(target) {
                return Some(progress(moving, cx));
            }
        }
        self.row_status_words(target).map(|words| {
            div()
                .truncate()
                .text_role(TextRole::RowDetail)
                .text_color(cx.theme().colors.text_muted)
                .child(words.to_owned())
                .into_any_element()
        })
    }

    pub(crate) fn settings_picker(
        view: &Entity<Self>,
        popover: gpui::SharedString,
        trigger: impl IntoElement,
        computer: String,
        target: Target,
        source: Option<RemoteSource>,
        cx: &App,
    ) -> PopoverMenu {
        let handle = view.read(cx).settings_menu.clone();
        let view = view.clone();
        PopoverMenu::new(
            popover,
            trigger,
            move |window, cx| {
                Self::destination_menu(
                    &view,
                    target.clone(),
                    source.clone(),
                    Some(Heading::Lives(computer.clone())),
                    window,
                    cx,
                )
            },
        )
        .with_handle(handle)
    }

    #[cfg(feature = "shots")]
    pub fn open_settings_menu(
        view: &Entity<Self>,
        target: Target,
        computer: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        let handle = view.read(cx).settings_menu.clone();
        let menu = Self::destination_menu(view, target, None, Some(Heading::Lives(computer)), window, cx);
        handle.open(menu, window, cx);
    }

    pub fn menu(
        view: &Entity<Self>,
        target: Target,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Menu> {
        Self::menu_from(view, target, None, window, cx)
    }

    pub(crate) fn menu_from(
        view: &Entity<Self>,
        target: Target,
        source: Option<RemoteSource>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Menu> {
        Self::destination_menu(view, target, source, None, window, cx)
    }

    /// Runs on in a conversation: its computer picked, then where else it can go.
    pub(crate) fn runs_on_menu(view: &Entity<Self>, target: Target, source: Option<RemoteSource>, computer: String, here: Option<String>, window: &mut Window, cx: &mut App) -> Entity<Menu> {
        Self::destination_menu(view, target, source, Some(Heading::RunsOn(computer, here)), window, cx)
    }

    fn destination_menu(
        view: &Entity<Self>,
        target: Target,
        source: Option<RemoteSource>,
        current: Option<Heading>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Menu> {
        let state = view.read(cx);
        let busy = state.busy(&target);
        let busy_words = state
            .moving(&target)
            .map_or_else(|| state.waking_words(&target).map(str::to_owned), |moving| moving.progress.clone());
        let source_error = source
            .as_ref()
            .map(|source| {
                format!(
                    "Kuvo on {} couldn’t be reached. Check the connection and try again.",
                    source.name
                )
            })
            .unwrap_or_else(|| "Couldn’t load your computers.".into());
        let return_to = window.focused(cx);
        let here = match &current {
            Some(Heading::RunsOn(_, here)) => here.clone().filter(|_| state.client.here()),
            _ => None,
        };
        let lives = crate::computers::icon_of(&state.client, source.as_ref().map(|source| source.key.as_str()));
        let heading = move || match &current {
            Some(Heading::Lives(computer)) => vec![MenuItem::Entry(MenuEntry::new(computer.clone()).checked(true))],
            Some(Heading::RunsOn(computer, _)) => vec![MenuItem::Header("Runs on".into()), MenuItem::Entry(MenuEntry::new(computer.clone()).icon(lives).checked(true))],
            None => vec![MenuItem::Header("Move to…".into())],
        };
        let menu = cx.new(|cx| Menu::new(cx).width(px(320.)));
        let with = |mut items: Vec<MenuItem>, more: MenuItem| {
            items.push(more);
            items
        };
        if busy {
            let status = MenuItem::Loading(busy_words.unwrap_or_else(|| "Starting the move…".into()).into());
            menu.update(cx, |menu, cx| menu.set_items(with(heading(), status), cx));
            return menu;
        }
        // Reads where it can go; its Try Again reads it again, the menu staying open. (It holds
        // itself only weakly: what's running it, or the Try Again showing, keeps it.)
        type Read = dyn Fn(&mut Window, &mut App);
        let again: Rc<RefCell<Option<Weak<Read>>>> = Rc::default();
        let (view, menu_weak) = (view.downgrade(), menu.downgrade());
        let read: Rc<Read> = Rc::new({
            let again = again.clone();
            move |window, cx| {
                let (Some(state), Some(menu)) = (view.upgrade(), menu_weak.upgrade()) else { return };
                let state = state.read(cx);
                let (live, nearest) = (state.live, state.client.clone());
                // (As its conversation reaches it: by its key, over the connection there is now.)
                let client = match &source {
                    Some(source) => state.client.peer_for_owner(&source.key, &source.name),
                    None => state.client.clone(),
                };
                // (One that sleeps isn't woken to look: this computer says where things on it can go.)
                let from = source.as_ref().filter(|_| client.asleep() && state.client.advertises(kuvo_box::boxes::WAITS_FOR_WORK)).map(|source| (state.client.clone(), source.key.clone()));
                let asleep = from.is_some();
                let this = again.borrow().as_ref().and_then(Weak::upgrade);
                let failed = {
                    let this = this.clone();
                    move |words: String| match this.clone() {
                        Some(read) => MenuItem::retry(words, move |window, cx| read(window, cx)),
                        None => MenuItem::Failed(words.into()),
                    }
                };
                if live {
                    menu.update(cx, |menu, cx| menu.set_items(with(heading(), MenuItem::Loading("Looking for your computers…".into())), cx));
                }
                let (source_client, target_for_read) = (client.clone(), target.clone());
                let look = move || match from {
                    Some((nearest, from)) => nearest.move_places_from(&target_for_read, &from),
                    None => client.move_places(&target_for_read),
                };
                let (view, target, return_to, source_error) = (view.clone(), target.clone(), return_to.clone(), source_error.clone());
                let (heading, here) = (heading.clone(), here.clone());
                let fill = move |result: kuvo_box::Result<Places>, menu: &mut Menu, cx: &mut Context<Menu>| {
                    let mut items = heading();
                    match result {
                        Ok(list) if list.places.is_empty() => {
                            items.push(MenuItem::Empty("No other computers yet.".into()))
                        }
                        Ok(list) => {
                            let project = list.project;
                            let why = |place: &Place| place.why.clone().unwrap_or_else(|| "This computer needs a newer version of Kuvo to move things from here. It updates by itself: try again once it has.".into());
                            let can = |place: &Place| place.ok && (asleep || place.confirm.is_some());
                            // One reason for every computer (the thing moved is busy, say): said once, over
                            // them, rather than under each.
                            let shared = list.places.first().filter(|_| list.places.len() > 1 && list.places.iter().all(|place| !can(place)))
                                .map(why)
                                .filter(|first| list.places.iter().all(|place| why(place) == *first));
                            if let Some(shared) = &shared {
                                items.push(failed(shared.clone()));
                            }
                            for place in list.places {
                                let mut entry = MenuEntry::new(if here.as_ref() == Some(&place.key) { crate::launch::HERE.to_owned() } else { place.name.clone() }).icon(crate::computers::icon_of(&nearest, Some(&place.key)));
                                if can(&place) {
                                    let (view, return_to) = (view.clone(), return_to.clone());
                                    let choice = Choice {
                                        client: source_client.clone(),
                                        target: target.clone(),
                                        place,
                                        project: project.clone(),
                                        ticks: Ticks::default(),
                                        unasked: asleep,
                                    };
                                    entry = entry.on_select(move |window, cx| {
                                        view.update(cx, |view, cx| {
                                            view.pick(choice.clone(), return_to.clone(), window, cx)
                                        })
                                        .ok();
                                    });
                                    items.push(MenuItem::Entry(entry));
                                } else {
                                    let why = why(&place);
                                    items.push(MenuItem::Entry(entry.disabled(true)));
                                    if shared.is_none() {
                                        items.push(failed(why));
                                    }
                                }
                            }
                        }
                        Err(error) => items.push(failed(words(&error, &source_error))),
                    }
                    menu.set_items(items, cx);
                };
                if live {
                    let weak = menu.downgrade();
                    window
                        .spawn(cx, async move |cx| {
                            let result = cx
                                .background_executor()
                                .spawn(async move { look() })
                                .await;
                            weak.update(cx, |menu, cx| fill(result, menu, cx)).ok();
                            // (Kept to here, so its Try Again can still run it.)
                            drop(this);
                        })
                        .detach();
                } else {
                    let result = look();
                    menu.update(cx, |menu, cx| fill(result, menu, cx));
                }
            }
        });
        *again.borrow_mut() = Some(Rc::downgrade(&read));
        read(window, cx);
        menu
    }

    #[cfg(feature = "shots")]
    pub fn ask(
        &mut self,
        target: Target,
        place: Place,
        return_to: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choice = Choice {
            client: self.client.clone(),
            target,
            place,
            project: None,
            ticks: Ticks::default(),
            unasked: false,
        };
        self.ask_choice(choice, return_to, window, cx);
    }

    /// A place picked for something on `client`'s computer, which sleeps, as its menu does.
    #[cfg(feature = "shots")]
    pub fn pick_asleep(&mut self, client: BoxClient, target: Target, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.pick(Choice { client, target, place, project: None, ticks: Ticks::default(), unasked: true }, None, window, cx);
    }

    fn pick(&mut self, choice: Choice, return_to: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        // (With nothing to ask, picking it is the go-ahead.)
        if choice.unasked && choice.place.confirm.is_none() {
            self.wake_to_ask(choice, return_to, window, cx);
        } else {
            self.ask_choice(choice, return_to, window, cx);
        }
    }

    /// Gone ahead with while its computer sleeps: that's woken, once, and says how it can go. Where
    /// that's what was confirmed, it goes; anything else is asked about first. Nothing was moved
    /// where it can't, and Try Again starts here again.
    fn wake_to_ask(&mut self, choice: Choice, return_to: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        let target = choice.target.clone();
        if self.busy(&target) {
            return;
        }
        self.notices.retain(|notice| notice.target() != &target);
        self.trips.remove(&target);
        self.canceling.remove(&target);
        self.pending.insert(target.clone(), None);
        self.waking.extend(crate::waking::words(&choice.client).map(|words| (target.clone(), words)));
        self._tasks.retain(|task| !task.is_ready());
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let answer = match choice.client.wake().await {
                Ok(()) => {
                    let (client, item) = (choice.client.clone(), target.clone());
                    cx.background_executor().spawn(async move { client.move_places(&item) }).await
                }
                Err(error) => Err(error),
            };
            this.update_in(cx, |view, window, cx| {
                view.pending.remove(&target);
                view.waking.remove(&target);
                if view.canceling.remove(&target) {
                    return view.dismiss_trip(&target, cx);
                }
                let list = match answer {
                    Ok(list) => list,
                    Err(error) => return view.failed(choice, None, words(&error, "Couldn’t check this computer. Check the connection and try again."), None, cx),
                };
                let project = list.project;
                match list.places.into_iter().find(|place| place.key == choice.place.key) {
                    Some(place) if place.ok && project.is_none() && place.confirm.is_some() && choice.same_question(&place) => view.start(Choice { unasked: false, ..choice.at(place) }, cx),
                    Some(place) if place.ok && place.confirm.is_some() => view.ask_choice(Choice { project, unasked: false, ..choice.asked_again(place) }, return_to, window, cx),
                    Some(place) => {
                        let why = place.why.clone().unwrap_or_else(|| TOO_OLD.into());
                        view.failed(choice, None, why, None, cx);
                    }
                    None => view.failed(choice, None, GONE.into(), None, cx),
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn ask_choice(
        &mut self,
        choice: Choice,
        return_to: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy(&choice.target) || !choice.place.ok || choice.place.confirm.is_none() {
            return;
        }
        self.retrying = None;
        if choice.project.is_some() {
            self.begin_trip(choice, cx);
            return;
        }
        self.confirm = Some(choice);
        self.return_to = return_to;
        let focus = self.focus.clone();
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    /// A project's session: signed in to where it goes first, then asked about where there's
    /// something to choose.
    fn begin_trip(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let target = choice.target.clone();
        self.notices.retain(|notice| notice.target() != &target);
        self.asking.remove(&target);
        self.signing_in.remove(&target);
        let Some(needs) = &choice.place.needs else { return self.ask_trip(choice, cx) };
        let (key, account) = (sign_ins::key(needs.side == Side::Agents, &needs.account.id), needs.account.name.clone());
        self.signing_in.insert(target.clone(), SigningIn { choice, key, account, sign_ins: None, listed: true, was_out: false, _watch: None });
        self.show_sign_in(&target, cx);
    }

    /// Asked over its message box where there's something to choose or something stops; else it goes
    /// at once, and can be called off there.
    fn ask_trip(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if choice.asks() {
            self.asking.insert(choice.target.clone(), choice);
            cx.notify();
            return;
        }
        self.start(choice, cx);
    }

    // MARK: Signing in before it leaves

    /// Opens the plans of the computer `target` goes to.
    pub(crate) fn show_sign_in(&mut self, target: &Target, cx: &mut Context<Self>) {
        let Some(signing) = self.signing_in.get_mut(target) else { return };
        signing.listed = true;
        let place = &signing.choice.place;
        cx.emit(SignInFirst { target: target.clone(), computer: place.key.clone(), place: place.name.clone(), key: signing.key.clone(), account: signing.account.clone(), home: place.home });
        cx.notify();
    }

    /// The plans are open for `target`, going by `sign_ins` (none: that computer has gone).
    pub(crate) fn signs_in_with(&mut self, target: &Target, sign_ins: Option<Entity<SignIns>>, cx: &mut Context<Self>) {
        let Some(sign_ins) = sign_ins else {
            if let Some(signing) = self.signing_in.remove(target) {
                self.failed(signing.choice, None, GONE.into(), None, cx);
            }
            return;
        };
        let of = target.clone();
        let watch = cx.observe(&sign_ins, move |this: &mut Self, _, cx| this.follow_sign_in(&of, false, cx));
        if let Some(signing) = self.signing_in.get_mut(target) {
            (signing.sign_ins, signing._watch) = (Some(sign_ins), Some(watch));
        }
        self.follow_sign_in(target, false, cx);
    }

    /// The plans over the app have gone. What goes on there is waited for; with nothing going on,
    /// the person thought better of it.
    pub(crate) fn sign_in_put_away(&mut self, cx: &mut Context<Self>) {
        let listed: Vec<Target> = self.signing_in.iter_mut().filter_map(|(target, signing)| std::mem::take(&mut signing.listed).then(|| target.clone())).collect();
        for target in listed {
            self.follow_sign_in(&target, true, cx);
        }
    }

    /// How the sign-in `target` waits for stands now (`closed`: its plans were just put away).
    fn follow_sign_in(&mut self, target: &Target, closed: bool, cx: &mut Context<Self>) {
        let Some(signing) = self.signing_in.get_mut(target) else { return };
        let Some(sign_ins) = signing.sign_ins.clone() else {
            if closed {
                self.signing_in.remove(target);
                cx.notify();
            }
            return;
        };
        let now = sign_ins.read(cx).now_of(&signing.key, cx);
        cx.notify();
        match now {
            // (Said to be signed in to while its computer says it isn't: an old reading. Only one
            // seen here is news, or one the person went by.)
            Now::In if (signing.was_out || closed) && sign_ins.read(cx).settled() => {
                let listed = signing.listed;
                let Some(mut signing) = self.signing_in.remove(target) else { return };
                signing.choice.place.needs = None;
                if listed {
                    cx.emit(SignedInThere);
                }
                self.ask_trip(signing.choice, cx);
            }
            Now::In => signing.was_out |= closed,
            Now::Unknown if !closed => {}
            Now::Coming { .. } | Now::Browser { .. } | Now::Asks { .. } => signing.was_out = true,
            _ if signing.listed => signing.was_out = true,
            Now::Stopped { why, .. } => {
                if let Some(signing) = self.signing_in.remove(target) {
                    self.failed(signing.choice, None, why, None, cx);
                }
            }
            Now::Out { .. } | Now::Unknown => {
                self.signing_in.remove(target);
            }
        }
    }

    /// The sign-in `target` waits for, once its plans were put away: the account, and what it asks
    /// for there now.
    pub(crate) fn signing_in(&self, target: &Target, cx: &App) -> Option<(&Choice, &str, Option<gpui::SharedString>)> {
        let signing = self.signing_in.get(target).filter(|signing| !signing.listed)?;
        let asks = signing.sign_ins.as_ref().and_then(|sign_ins| match sign_ins.read(cx).now_of(&signing.key, cx) {
            Now::Asks { says, .. } => Some(says),
            _ => None,
        });
        Some((&signing.choice, &signing.account, asks))
    }

    // MARK: Whether it can go

    /// Whether the computer `target` goes to is still being asked if it can take it: what was
    /// chosen, and whether that takes long.
    pub(crate) fn checking(&self, target: &Target) -> Option<(&Choice, bool)> {
        let choice = self.trips.get(target)?;
        let checks = match self.pending.get(target)? {
            Some(moving) => moving.is_checking(),
            None => true,
        };
        checks.then(|| (choice, self.checks.get(target).is_some_and(|(slow, _)| *slow)))
    }

    /// Whether it says that a check goes on.
    #[cfg(feature = "stand-in")]
    pub fn says_it_checks(&self, target: &Target) -> bool {
        self.checking(target).is_some_and(|(_, slow)| slow)
    }

    /// Says that a check goes on, once it has for a while.
    fn time_check(&mut self, target: &Target, cx: &mut Context<Self>) {
        let of = target.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW_CHECK).await;
            this.update(cx, |this, cx| {
                if let Some((slow, _)) = this.checks.get_mut(&of) {
                    *slow = true;
                    cx.notify();
                }
            })
            .ok();
        });
        self.checks.insert(target.clone(), (false, task));
    }

    /// Cancel or Dismiss in what's said over the message box, whichever that is now: the session
    /// stays.
    pub(crate) fn call_off(&mut self, target: &Target, cx: &mut Context<Self>) {
        cx.notify();
        if self.asking.remove(target).is_some() {
            return;
        }
        if let Some(signing) = self.signing_in.remove(target) {
            if let Some(sign_ins) = signing.sign_ins {
                sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel(&signing.key, cx));
            }
            return;
        }
        if self.notices.iter().any(|notice| matches!(notice, Notice::Failed { choice, .. } if choice.target == *target)) {
            return self.dismiss_trip(target, cx);
        }
        if let Some(client) = self.trips.get(target).map(|choice| choice.client.clone()) {
            self.cancel(target, client, cx);
        }
    }

    /// Goes without the one that can't go.
    pub(crate) fn go_without(&mut self, target: &Target, cx: &mut Context<Self>) {
        let Some((mut choice, who)) = self.notices.iter().find_map(|notice| match notice {
            Notice::Failed { choice, who: Some(who), .. } if choice.target == *target => Some((choice.clone(), who.clone())),
            _ => None,
        }) else { return };
        choice.ticks.without.insert(who);
        self.start(choice, cx);
    }

    /// The conversation on screen: its trip is said there. Left again, what only said it arrived
    /// has been read.
    pub(crate) fn set_open(&mut self, open: Option<Target>, cx: &mut Context<Self>) {
        if self.open == open {
            return;
        }
        if let Some(left) = std::mem::replace(&mut self.open, open) {
            self.read_arrival(&left, cx);
        }
        cx.notify();
    }

    /// What said that `target` arrived has been read (it was left, or written in).
    pub(crate) fn read_arrival(&mut self, target: &Target, cx: &mut Context<Self>) {
        let count = self.notices.len();
        let trip = self.trips.contains_key(target);
        self.notices.retain(|notice| !(trip && matches!(notice, Notice::Done { target: done, .. } if done == target)));
        if self.notices.len() != count {
            cx.notify();
        }
    }

    /// How the last trip of `target` from this window ended, or why that isn't known.
    pub(crate) fn trip_notice(&self, target: &Target) -> Option<&Notice> {
        self.notices.iter().rev().find(|notice| notice.target() == target).filter(|_| self.trips.contains_key(target))
    }

    /// `target` on its way with its files: how it stands (none inside: only just asked for).
    pub(crate) fn trip_under_way(&self, target: &Target) -> Option<Option<&Moving>> {
        match self.moving(target) {
            Some(moving) => (moving.trip.is_some() || self.trips.contains_key(target)).then_some(Some(moving)),
            None => (self.trips.contains_key(target) && self.pending.contains_key(target)).then_some(None),
        }
    }

    pub(crate) fn is_canceling(&self, target: &Target) -> bool {
        self.canceling.contains(target)
    }

    /// Calls the trip off, asked of `client`, the computer it's leaving. Refused (it's starting
    /// there already): it goes on, and its phase says so.
    pub(crate) fn cancel(&mut self, target: &Target, client: BoxClient, cx: &mut Context<Self>) {
        let id = match self.moving(target) {
            Some(moving) if moving.can_cancel() => Some(moving.id.clone()),
            None if self.pending.contains_key(target) => None,
            _ => return,
        };
        if !self.canceling.insert(target.clone()) {
            return;
        }
        cx.notify();
        // (Its computer hasn't answered yet: called off as soon as it has.)
        let Some(id) = id else { return };
        let (target, asked) = (target.clone(), id.clone());
        let done = move |view: &mut Self, answer: kuvo_box::Result<()>, cx: &mut Context<Self>| {
            view.canceling.remove(&target);
            if answer.is_ok() {
                // (The person ended it themselves: there's nothing more to say.)
                view.pending.remove(&target);
                view.trips.remove(&target);
                view.checks.remove(&target);
                view.remove_progress(&id);
            }
            cx.notify();
        };
        if !self.live {
            done(self, client.cancel_move(&asked), cx);
            return;
        }
        self._tasks.retain(|task| !task.is_ready());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { client.cancel_move(&asked) }).await;
            this.update(cx, |view, cx| done(view, answer, cx)).ok();
        }));
    }

    /// Tries the trip of `target` that failed again, with what was chosen for it.
    pub(crate) fn retry_trip(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.notices.iter().find_map(|notice| match notice {
            Notice::Failed { choice, .. } if choice.target == *target => Some(choice.clone()),
            _ => None,
        }) else { return };
        self.retry(choice, window, cx);
    }

    pub(crate) fn is_retrying(&self) -> bool {
        self.retrying.is_some()
    }

    /// Reads how `target`'s move stands now (a window that isn't followed live, in tests).
    #[cfg(feature = "stand-in")]
    pub fn read_receipt_at_once(&mut self, target: &Target, cx: &mut Context<Self>) {
        let (Some(id), Some(choice)) = (self.moving(target).map(|moving| moving.id.clone()), self.trips.get(target).cloned()) else { return };
        if let Ok(receipt) = choice.client.move_receipt(&id) {
            self.take_receipt(&choice, receipt, cx);
        }
    }

    pub(crate) fn asking(&self, target: &Target) -> Option<&Choice> {
        self.asking.get(target)
    }

    pub(crate) fn tick(&mut self, target: &Target, change: impl FnOnce(&mut Ticks), cx: &mut Context<Self>) {
        let failed = self.notices.iter_mut().find_map(|notice| match notice {
            Notice::Failed { choice, .. } if choice.target == *target => Some(choice),
            _ => None,
        });
        let asked = self.confirm.as_mut().filter(|choice| choice.target == *target && !self.pending.contains_key(target));
        if let Some(choice) = asked.or(self.asking.get_mut(target)).or(failed) {
            change(&mut choice.ticks);
            cx.notify();
        }
    }

    /// The question's answer: goes with what's ticked, or stays.
    pub fn answer(&mut self, target: &Target, goes: bool, cx: &mut Context<Self>) {
        let Some(choice) = self.asking.remove(target) else { return };
        if goes {
            self.start(choice, cx);
        }
        cx.notify();
    }

    /// Ticks what goes with the bot asked about.
    #[cfg(feature = "shots")]
    pub fn tick_sessions(&mut self, settings: bool, cx: &mut Context<Self>) {
        let Some(target) = self.confirm.as_ref().map(|choice| choice.target.clone()) else { return };
        self.tick(&target, |ticks| (ticks.sessions, ticks.env) = (true, settings), cx);
    }

    /// The open confirm as it stands while its move is sent.
    #[cfg(feature = "shots")]
    pub fn show_sending(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.confirm.as_ref().map(|choice| choice.target.clone()) else { return };
        self.pending.insert(target, None);
        cx.notify();
    }

    /// Goes with the settings files too, as they're named.
    #[cfg(feature = "shots")]
    pub fn answer_with_settings(&mut self, target: &Target, cx: &mut Context<Self>) {
        self.tick(target, |ticks| ticks.env = true, cx);
        self.answer(target, true, cx);
    }

    fn close_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm = None;
        if let Some(focus) = self.return_to.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Whether the open confirm's move was sent and isn't answered yet.
    fn sending(&self) -> bool {
        self.confirm.as_ref().is_some_and(|choice| self.pending.contains_key(&choice.target))
    }

    /// Cancel or Escape: not once it's sent.
    fn cancel_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sending() {
            self.close_confirm(window, cx);
        }
    }

    /// The move of `target` is under way, or couldn't start: that's said elsewhere, and its confirm
    /// goes.
    fn answered(&mut self, target: &Target, cx: &mut Context<Self>) {
        if self.confirm.take_if(|choice| choice.target == *target).is_some() {
            self.refocus = self.return_to.take();
            cx.notify();
        }
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.confirm.clone().filter(|_| !self.sending()) else {
            return;
        };
        // (With its sessions, it stays until they're known to be those it named.)
        if choice.taking().is_some() && !choice.unasked && !self.busy(&choice.target) {
            return self.start(choice, cx);
        }
        let return_to = self.return_to.clone();
        self.close_confirm(window, cx);
        if choice.unasked {
            self.wake_to_ask(choice, return_to, window, cx);
        } else {
            self.start(choice, cx);
        }
    }

    fn start(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let target = &choice.target;
        if self.busy(target) {
            return;
        }
        self.notices.retain(|notice| notice.target() != target);
        self.retrying = None;
        self.pending.insert(target.clone(), None);
        self.canceling.remove(target);
        if choice.project.is_some() {
            self.trips.insert(target.clone(), choice.clone());
            self.time_check(&choice.target, cx);
        } else {
            self.trips.remove(target);
        }
        let (client, to, along, taking) = (choice.client.clone(), choice.place.key.clone(), choice.along(), choice.taking());
        // (The computer it leaves wakes the one it goes to.)
        match crate::waking::words(&client).or_else(|| crate::waking::words(&self.client.peer_for_owner(&to, &choice.place.name))) {
            Some(words) => self.waking.insert(target.clone(), words),
            None => self.waking.remove(target),
        };
        if !self.live && !client.asleep() {
            match client.begin_move(target, &to, along.as_ref(), taking.as_ref()) {
                Ok(accepted) => {
                    self.answered(target, cx);
                    let id = accepted.moving.id.clone();
                    self.pending.insert(target.clone(), Some(accepted.moving));
                    match client.move_receipt(&id) {
                        Ok(receipt) => {
                            self.take_receipt(&choice, receipt, cx);
                        }
                        Err(error) => self.tracking_problem(target, receipt_problem(&error).0, cx),
                    }
                }
                Err(error) => self.start_problem(choice, &error, cx),
            }
            return;
        }
        let target = target.clone();
        let mut soon = if along.is_some() && client.same_connection(&self.client) { SOON_TIMES } else { 0 };
        self._tasks.retain(|task| !task.is_ready());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let worker = cx.background_executor().clone();
            let (source, item) = (client.clone(), target.clone());
            let id = match worker
                .spawn(async move { source.begin_move(&item, &to, along.as_ref(), taking.as_ref()) })
                .await
            {
                Ok(accepted) => {
                    let id = accepted.moving.id.clone();
                    if this
                        .update(cx, |view, cx| {
                            view.pending.insert(target.clone(), Some(accepted.moving));
                            view.answered(&target, cx);
                            if view.canceling.remove(&target) {
                                view.cancel(&target, client.clone(), cx);
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    id
                }
                Err(error) => {
                    this.update(cx, |view, cx| view.start_problem(choice, &error, cx)).ok();
                    return;
                }
            };
            let mut delay = Duration::from_secs(2);
            loop {
                let (source, receipt_id) = (client.clone(), id.clone());
                let result = worker.spawn(async move { source.move_receipt(&receipt_id) }).await;
                let again = this.update(cx, |view, cx| {
                    // An in-flight read may arrive after dismissal or after a later move started.
                    if !matches!(view.pending.get(&target), Some(Some(moving)) if moving.id == id) {
                        return false;
                    }
                    match result {
                        Ok(receipt) => {
                            delay = if soon > 0 { SOON } else { Duration::from_secs(2) };
                            soon = soon.saturating_sub(1);
                            view.clear_tracking_problem(&target, cx);
                            view.take_receipt(&choice, receipt, cx)
                        }
                        Err(error) => {
                            let (message, retry) = receipt_problem(&error);
                            view.tracking_problem(&target, message, cx);
                            delay = (delay * 2).min(Duration::from_secs(60));
                            retry
                        }
                    }
                });
                if !matches!(again, Ok(true)) {
                    break;
                }
                worker.timer(delay).await;
                if !matches!(this.update(cx, |view, _| matches!(view.pending.get(&target), Some(Some(moving)) if moving.id == id)), Ok(true)) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn start_problem(&mut self, choice: Choice, error: &Error, cx: &mut Context<Self>) {
        if choice.taking().is_some() && error.status() == Some(409) {
            return self.look_again(choice, error, cx);
        }
        self.answered(&choice.target, cx);
        // (A computer didn't wake: nothing was sent, and Try Again wakes it again.)
        if kuvo_box::boxes::wake_failed(error) {
            if self.canceling.remove(&choice.target) {
                return self.dismiss_trip(&choice.target, cx);
            }
            return self.failed(choice, None, words(error, "The computer couldn’t be woken."), None, cx);
        }
        if let Some(refusal) = error.refusal().filter(|refusal| (400..500).contains(&refusal.status)) {
            // (Called off before it was refused: it stays, as they wanted.)
            if self.canceling.remove(&choice.target) {
                self.dismiss_trip(&choice.target, cx);
                return;
            }
            let message = words(error, DECLINED);
            self.stopped(choice, refusal.title.clone(), message, refusal.reason.as_deref(), refusal.field.as_deref(), cx);
        } else {
            self.tracking_problem(&choice.target, "Kuvo couldn’t confirm that the move started. Check both computers before trying again.", cx);
        }
    }

    /// Refused with a bot's sessions: where they aren't those it named any more, its confirm asks
    /// about them as they are now. (Put away meanwhile, Try Again does.)
    fn look_again(&mut self, choice: Choice, error: &Error, cx: &mut Context<Self>) {
        let (client, item) = (choice.client.clone(), choice.target.clone());
        let (title, message) = (error.refusal().and_then(|refusal| refusal.title.clone()), words(error, DECLINED));
        crate::live::run(self, self.live, cx, move || client.move_places(&item), move |view: &mut Self, answer: kuvo_box::Result<Places>, cx| {
            let revision = |place: &Place| place.companions.as_ref().map(|companions| companions.revision.clone());
            let fresh = answer.ok().and_then(|list| list.places.into_iter().find(|place| place.key == choice.place.key))
                .filter(|place| place.ok && place.confirm.is_some() && revision(place) != revision(&choice.place));
            let open = view.confirm.as_ref().is_some_and(|open| open.target == choice.target);
            match fresh.filter(|_| open) {
                Some(place) => {
                    view.pending.remove(&choice.target);
                    view.waking.remove(&choice.target);
                    let mut asked = choice.at(place);
                    asked.ticks.changed = true;
                    view.confirm = Some(asked);
                    cx.notify();
                }
                _ => {
                    view.answered(&choice.target, cx);
                    view.failed(choice, title, message, None, cx);
                }
            }
        })
        .into_task()
        .into_iter()
        .for_each(|task| self._tasks.push(task));
        cx.notify();
    }

    fn tracking_problem(&mut self, target: &Target, message: &'static str, cx: &mut Context<Self>) {
        if self.notices.iter().any(|notice| matches!(notice, Notice::Tracking { target: item, message: old } if item == target && *old == message)) {
            return;
        }
        self.clear_tracking_problem(target, cx);
        self.notices.push(Notice::Tracking {
            target: target.clone(),
            message,
        });
        cx.notify();
    }

    fn clear_tracking_problem(&mut self, target: &Target, cx: &mut Context<Self>) {
        let count = self.notices.len();
        self.notices.retain(
            |notice| !matches!(notice, Notice::Tracking { target: item, .. } if item == target),
        );
        if self.notices.len() != count {
            cx.notify();
        }
    }

    /// Stops following a trip that can't be followed.
    pub(crate) fn dismiss_trip(&mut self, target: &Target, cx: &mut Context<Self>) {
        self.notices.retain(|notice| notice.target() != target);
        if let Some(Some(moving)) = self.pending.remove(target) {
            self.remove_progress(&moving.id);
        }
        self.trips.remove(target);
        self.checks.remove(target);
        cx.notify();
    }

    fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        let tracking = self.notices.iter().rposition(|notice| matches!(notice, Notice::Tracking { .. }));
        if let Some(Notice::Tracking { target, .. }) = tracking.map(|at| self.notices.remove(at))
            && let Some(Some(moving)) = self.pending.remove(&target)
        {
            self.remove_progress(&moving.id);
        }
        self.retrying = None;
        cx.notify();
    }

    fn take_receipt(&mut self, choice: &Choice, receipt: Receipt, cx: &mut Context<Self>) -> bool {
        let target = &choice.target;
        match receipt {
            Receipt::Moving { moving } => {
                if let Some(last) = self.pending.get_mut(target)
                    && last.as_ref() != Some(&moving)
                {
                    *last = Some(moving);
                    cx.notify();
                }
                true
            }
            Receipt::Done {
                moved,
                title,
                message,
                note,
                stays,
            } => {
                self.pending.remove(target);
                self.checks.remove(target);
                self.remove_progress(&moved.id);
                self.notices.push(Notice::Done {
                    moved,
                    target: target.clone(),
                    title,
                    message,
                    note,
                    stays,
                });
                cx.emit(MoveFinished(target.clone()));
                cx.notify();
                false
            }
            Receipt::Failed { title, message, reason, field } => {
                if let Some(Some(moving)) = self.pending.remove(target) {
                    self.remove_progress(&moving.id);
                }
                self.stopped(choice.clone(), title, message, reason.as_deref(), field.as_deref(), cx);
                false
            }
        }
    }

    fn remove_progress(&mut self, id: &str) {
        self.said.moves.retain(|moving| moving.id != id);
        for peer in &mut self.said.elsewhere {
            peer.moves.retain(|moving| moving.id != id);
        }
    }

    /// It can't go, as its computer says: what for, and which session where it's one of those.
    fn stopped(&mut self, choice: Choice, title: Option<String>, message: String, reason: Option<&str>, field: Option<&str>, cx: &mut Context<Self>) {
        let env = choice.project.as_ref().is_some_and(|project| project.env.is_some()) && choice.ticks.env;
        if reason == Some(BY_SETTINGS) && env {
            return self.ask_about_new_names(choice, title, message, cx);
        }
        let who = field.filter(|id| reason == Some(BY_SESSION) && choice.going().any(|other| other.id == *id)).map(str::to_owned);
        self.failed(choice, title, message, who, cx);
    }

    /// The settings files aren't those the yes was for: which they are now is read, and asked about.
    fn ask_about_new_names(&mut self, choice: Choice, title: Option<String>, message: String, cx: &mut Context<Self>) {
        let (client, item) = (choice.client.clone(), choice.target.clone());
        // (Still being checked, as far as the person can see.)
        self.pending.insert(item.clone(), None);
        crate::live::run(self, self.live, cx, move || client.move_places(&item), move |view: &mut Self, answer: kuvo_box::Result<Places>, cx| {
            let target = choice.target.clone();
            view.pending.remove(&target);
            if view.canceling.remove(&target) {
                return view.dismiss_trip(&target, cx);
            }
            let fresh = answer.ok().and_then(|list| Some((list.places.into_iter().find(|place| place.key == choice.place.key)?, list.project)));
            let renewed = fresh.filter(|(place, _)| place.ok).map(|(place, project)| choice.clone().renewed(place, project));
            match renewed {
                Some((choice, true)) => {
                    view.asking.insert(target, choice);
                    cx.notify();
                }
                Some((choice, false)) => view.failed(choice, title, message, None, cx),
                None => view.failed(choice, title, message, None, cx),
            }
        })
        .into_task()
        .into_iter()
        .for_each(|task| self._tasks.push(task));
        cx.notify();
    }

    fn failed(&mut self, choice: Choice, title: Option<String>, message: String, who: Option<String>, cx: &mut Context<Self>) {
        self.pending.remove(&choice.target);
        self.checks.remove(&choice.target);
        self.canceling.remove(&choice.target);
        self.notices
            .retain(|notice| notice.target() != &choice.target);
        // (Said over its message box, also where it stopped before it began.)
        if choice.project.is_some() {
            self.trips.insert(choice.target.clone(), choice.clone());
        }
        self.notices.push(Notice::Failed { choice, title, message, who });
        cx.notify();
    }

    fn retry(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        if self.retrying.is_some() {
            return;
        }
        if choice.unasked {
            return self.wake_to_ask(choice, window.focused(cx), window, cx);
        }
        let (client, item) = (choice.client.clone(), choice.target.clone());
        let done = move |view: &mut Self,
                         answer: kuvo_box::Result<Places>,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            view.retrying = None;
            if !view.notices.iter().any(|notice| matches!(notice, Notice::Failed { choice: failed, .. }
                if failed.target == choice.target && failed.place.key == choice.place.key))
            {
                cx.notify();
                return;
            }
            let fresh = match answer {
                Ok(list) => {
                    let project = list.project;
                    list.places.into_iter().find(|fresh| fresh.key == choice.place.key).map(|place| (place, project))
                }
                Err(error) => {
                    view.failed(
                        choice,
                        None,
                        words(
                            &error,
                            "Couldn’t check this computer. Check the connection and try again.",
                        ),
                        None,
                        cx,
                    );
                    return;
                }
            };
            match fresh {
                Some((place, project)) if place.ok && place.confirm.is_some() => {
                    // (As it's ticked by now, not as it was when Try Again was pressed.)
                    let ticks = view.notices.iter().find_map(|notice| match notice {
                        Notice::Failed { choice: failed, .. } if failed.target == choice.target => Some(failed.ticks.clone()),
                        _ => None,
                    });
                    let choice = Choice { ticks: ticks.unwrap_or_default(), ..choice };
                    view.notices.retain(|notice| notice.target() != &choice.target);
                    if choice.project.is_some() {
                        let needs = place.needs.is_some();
                        match choice.renewed(place, project) {
                            (choice, _) if needs => view.begin_trip(choice, cx),
                            (choice, true) => view.ask_trip(choice, cx),
                            // (What goes along was chosen already: it goes again with the same.)
                            (choice, false) => view.start(choice, cx),
                        }
                        return;
                    }
                    view.ask_choice(choice.at(place), window.focused(cx), window, cx);
                }
                Some((place, _)) => {
                    let message = place
                        .why
                        .clone()
                        .unwrap_or_else(|| TOO_OLD.into());
                    view.failed(Choice { place, ..choice }, None, message, None, cx);
                }
                None => view.failed(
                    choice,
                    None,
                    GONE.into(),
                    None,
                    cx,
                ),
            }
        };
        if self.live || client.asleep() {
            self.retrying = Some(cx.spawn_in(window, async move |this, cx| {
                // (Asked again by the user, so it's woken again if it sleeps.)
                let result = match client.wake().await {
                    Ok(()) => cx.background_executor().spawn(async move { client.move_places(&item) }).await,
                    Err(error) => Err(error),
                };
                this.update_in(cx, |view, window, cx| done(view, result, window, cx))
                    .ok();
            }));
            cx.notify();
        } else {
            done(self, client.move_places(&item), window, cx);
        }
    }
}

/// The settings files a bot's sessions have.
fn their_files(place: &Place) -> &[TheirFiles] {
    place.companions.as_ref().map(|companions| companions.settings.as_slice()).unwrap_or_default()
}

const TOO_OLD: &str = "This computer needs a newer version of Kuvo for this move. It updates by itself: try again once it has.";

const DECLINED: &str = "The source computer declined the move. Check the connection and try again.";

const GONE: &str = "That computer isn’t on the list anymore. Open Move to… to choose another.";

/// A transport problem says nothing about the outcome. Refusals requiring user action and
/// unknown receipts stop the automatic reads; a lost connection is retried more slowly.
fn receipt_problem(error: &Error) -> (&'static str, bool) {
    match error {
        Error::NotRunning(_) | Error::Unreachable(_) => {
            return ("Kuvo lost the connection to the source computer. It will check again.", true);
        }
        Error::NeedsUpdating { .. } => {
            return ("The computer it’s moving from can’t say how the move went. Your list shows where the conversation is now.", false);
        }
        _ => {}
    }
    match error.status() {
        Some(401 | 403) => (
            "This app no longer has access to the computer it’s moving from. Your list shows where the conversation is now.",
            false,
        ),
        Some(404) => (
            "The source computer no longer has this move’s receipt. Check where it is.",
            false,
        ),
        _ => (
            "Kuvo couldn’t read the move’s status. It will check again.",
            true,
        ),
    }
}

fn words(error: &Error, fallback: &str) -> String {
    error
        .refusal()
        .filter(|refusal| refusal.has_words())
        .map(|refusal| refusal.message.clone())
        .unwrap_or_else(|| fallback.to_owned())
}

/// Render the source's status line and its byte progress when given.
fn progress(moving: &Moving, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .debug_selector(|| "move-progress".into())
        .relative()
        .min_w_0()
        .child(
            div()
                .truncate()
                .text_role(TextRole::RowDetail)
                .text_color(c.text_muted)
                .child(moving.progress.clone().unwrap_or_else(|| "Moving…".into())),
        )
        .children(moving.fraction().map(|fraction| {
            // (Under the words, so the row stays as tall as it was.)
            div().absolute().left_0().right_0().top_full().mt(space::S0_5).child(kuvo_ui::Meter::new(fraction).thin())
        }))
        .into_any_element()
}

impl MovesView {
    /// This window's own box.
    pub(crate) fn nearest(&self) -> &BoxClient {
        &self.client
    }

    /// How many of its notices wait in the title bar's notifications.
    pub fn notice_count(&self) -> usize {
        self.notices.iter().filter(|notice| self.in_bell(notice)).count()
    }

    /// (A trip is said over its conversation while that's open, not in both places.)
    fn in_bell(&self, notice: &Notice) -> bool {
        self.open.as_ref() != Some(notice.target()) || !self.trips.contains_key(notice.target())
    }

    /// Seen in the notifications: what only said a move went through goes; what still needs you
    /// (one that failed, one that couldn't be followed) stays until it's done.
    pub fn seen(&mut self, cx: &mut Context<Self>) {
        let count = self.notices.len();
        let (open, trips) = (&self.open, &self.trips);
        self.notices.retain(|notice| !matches!(notice, Notice::Done { target, .. } if open.as_ref() != Some(target) || !trips.contains_key(target)));
        if self.notices.len() != count {
            cx.notify();
        }
    }

    /// The moves that failed, newest first: what couldn't move (`name`: what it's called now), and
    /// why.
    pub(crate) fn failures<'a>(&'a self, name: &'a dyn Fn(&Target) -> Option<String>) -> impl Iterator<Item = (String, String)> + 'a {
        self.notices.iter().rev().filter(|notice| self.in_bell(notice)).filter_map(|notice| match notice {
            Notice::Failed { choice, title, message, .. } => Some(couldnt_move(&choice.target, name(&choice.target), title.as_deref(), message)),
            _ => None,
        })
    }

    /// Its notices as rows of the title bar's notifications, newest first, each with its one action.
    /// `name`: what's called what now, for one that failed.
    pub fn listed(this: &Entity<Self>, name: &dyn Fn(&Target) -> Option<String>, cx: &App) -> Vec<AnyElement> {
        let view = this.read(cx);
        let retrying = view.retrying.is_some();
        view.notices
            .iter()
            .rev()
            .filter(|notice| view.in_bell(notice))
            .map(|notice| match notice {
                Notice::Done { moved, target, title, message, note, .. } => {
                    let (computer, target, this) = (moved.to.clone(), target.clone(), this.clone());
                    // (A bot's says what of its sessions stayed, and why.)
                    let wraps = note.is_some() && target.kind == Kind::Bot;
                    let label = moved.place.as_ref().map(|name| format!("Open on {name}")).unwrap_or_else(|| "Open on the other computer".into());
                    kuvo_ui::Notice::listed("move-done", kuvo_ui::Tone::Info, title.as_ref().unwrap_or(message).clone())
                        .icon(IconName::Check)
                        .detail_opt(title.as_ref().map(|_| message).or(note.as_ref()).cloned())
                        .when(wraps, kuvo_ui::Notice::wraps)
                        .trailing(Button::new("move-open", label).ghost().size(ButtonSize::Small).on_click(move |_, _, cx| {
                            this.update(cx, |view, cx| {
                                view.notices.retain(|notice| !matches!(notice, Notice::Done { target: done, .. } if *done == target));
                                cx.emit(OpenMoved { computer: computer.clone(), target: target.clone() });
                                cx.notify();
                            });
                        }))
                        .into_any_element()
                }
                Notice::Tracking { message, .. } => {
                    let this = this.clone();
                    kuvo_ui::Notice::listed("move-tracking", kuvo_ui::Tone::Warning, "Move status unavailable")
                        .detail(*message)
                        .wraps()
                        .trailing(Button::new("move-dismiss", "Dismiss").ghost().size(ButtonSize::Small).on_click(move |_, _, cx| {
                            this.update(cx, |view, cx| view.dismiss_notice(cx));
                        }))
                        .into_any_element()
                }
                Notice::Failed { choice, title, message, .. } => {
                    let (choice, this) = (choice.clone(), this.clone());
                    let (title, why) = couldnt_move(&choice.target, name(&choice.target), title.as_deref(), message);
                    kuvo_ui::Notice::listed("move-failed", kuvo_ui::Tone::Error, title)
                        .detail(why)
                        .wraps()
                        .trailing(Button::new("move-again", "Try Again").ghost().size(ButtonSize::Small).loading(retrying).on_click(move |_, window, cx| {
                            this.update(cx, |view, cx| view.retry(choice.clone(), window, cx));
                        }))
                        .into_any_element()
                }
            })
            .collect()
    }
}

/// `Couldn’t move Mira`, `Couldn’t move “Invoices”`, and why: what its computer said of it first,
/// where it said something.
fn couldnt_move(target: &Target, name: Option<String>, said: Option<&str>, message: &str) -> (String, String) {
    let title = match (target.kind, name) {
        (Kind::Bot, Some(name)) => format!("Couldn’t move {name}"),
        (_, Some(name)) => format!("Couldn’t move “{name}”"),
        (Kind::Bot, None) => "Couldn’t move the bot".into(),
        (Kind::Group, None) => "Couldn’t move the group chat".into(),
        (_, None) => "Couldn’t move the session".into(),
    };
    (title, said.into_iter().chain([message]).collect::<Vec<_>>().join(" "))
}

impl Render for MovesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.refocus.take() {
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let sending = self.sending();
        let prompt = self
            .confirm
            .as_ref()
            .and_then(|choice| Some((choice, choice.place.confirm.clone()?)))
            .map(|(choice, confirm)| {
                let label = if sending { self.waking.get(&choice.target).cloned().unwrap_or_else(|| "Starting…".into()) } else { confirm.label };
                // (Moving destroys nothing: its button is the primary one.)
                let card = kuvo_ui::ConfirmDialog::new("move-confirm", confirm.title, label)
                    .message(confirm.message)
                    .when_some(crate::trip::companions(&cx.entity(), choice, sending, cx), |card, choice| card.choice(choice))
                    .calm(true)
                    .width(kuvo_ui::ModalWidth::Medium)
                    .button_ids("move-cancel", "move-go")
                    .track_focus(&self.focus)
                    .on_cancel(crate::overlay::closing(cx, |view: &mut Self, window, cx| view.cancel_confirm(window, cx)))
                    .on_confirm(crate::overlay::closing(cx, |view: &mut Self, window, cx| view.submit(window, cx)));
                sheet(card.into_any_element(), crate::overlay::closing(cx, |view: &mut Self, window, cx| view.close_confirm(window, cx)), cx)
            });

        div().absolute().inset_0().children(prompt)
    }
}
