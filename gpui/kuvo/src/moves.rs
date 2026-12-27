//! Desktop controls for Move to Computer. A workspace asks the computer that owns the item.

use std::{cell::RefCell, collections::{HashMap, HashSet}, rc::{Rc, Weak}, time::Duration};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, Render, Styled, Task, Window, div, px,
};
use kuvo_box::moves::{Along, Leaving, Moves, Moving, Place, Places, Receipt, Target};
use kuvo_box::{
    BoxClient, Error,
    bots::Elsewhere,
    boxes::Boxes,
    follow::{Follow, Followed},
};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, IconName, StyledType, TextRole,
    menu::{Menu, MenuEntry, MenuItem, PopoverMenu, PopoverMenuHandle},
    theme::space,
};

use crate::settings::page::sheet;

pub struct MoveFinished(pub Target);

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
    /// A session in a project: what it leaves with, and what goes along once that's chosen.
    project: Option<Leaving>,
    along: Option<Along>,
}

/// What's asked before a project's session leaves, over its message box, as it's ticked so far.
pub(crate) struct Asking {
    choice: Choice,
    pub(crate) others: bool,
    pub(crate) env: bool,
}

impl Asking {
    pub(crate) fn place(&self) -> &Place {
        &self.choice.place
    }

    pub(crate) fn project(&self) -> &Leaving {
        self.choice.project.as_ref().expect("only a project's session is asked about")
    }

    /// The commands that stop as it leaves with those ticked.
    pub(crate) fn stops(&self) -> impl Iterator<Item = &str> {
        let project = self.project();
        project.stops.iter().filter(|stop| stop.session == self.choice.target.id || self.others && project.sessions.iter().any(|other| other.working && other.id == stop.session)).map(|stop| stop.command.as_str())
    }

    fn along(&self) -> Along {
        let project = self.project();
        // (Coming home, those that rest in that folder come too: it goes with its files.)
        let goes = |other: &&kuvo_box::moves::Beside| if other.working { self.others } else { self.choice.place.home };
        Along {
            with: project.sessions.iter().filter(goes).map(|other| other.id.clone()).collect(),
            env: project.env.is_some().then_some(self.env),
        }
    }
}

pub(crate) enum Notice {
    Done {
        moved: Moving,
        target: Target,
        title: Option<String>,
        message: String,
        note: Option<String>,
    },
    Tracking {
        target: Target,
        message: &'static str,
    },
    Failed {
        choice: Choice,
        title: Option<String>,
        message: String,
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
    computers: Option<Boxes>,
    live: bool,
    said: Moves,
    pending: HashMap<Target, Option<Moving>>,
    confirm: Option<Choice>,
    asking: HashMap<Target, Asking>,
    /// What this window took along with its files: said over its conversation while that's open.
    trips: HashMap<Target, Choice>,
    canceling: HashSet<Target>,
    /// Sessions asked home, until it's known how they can come.
    coming: HashSet<Target>,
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
            computers: None,
            live,
            said: Moves::default(),
            pending: HashMap::new(),
            confirm: None,
            asking: HashMap::new(),
            trips: HashMap::new(),
            canceling: HashSet::new(),
            coming: HashSet::new(),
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

    pub(crate) fn set_computers(&mut self, computers: Boxes) {
        self.computers = Some(computers);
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
        self.pending.contains_key(target).then_some("Starting the move…")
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
            .and_then(|moving| moving.progress.clone());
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
            Some(Heading::RunsOn(_, here)) => here.clone(),
            _ => None,
        };
        let heading = move || match &current {
            Some(Heading::Lives(computer)) => vec![MenuItem::Entry(MenuEntry::new(computer.clone()).checked(true))],
            Some(Heading::RunsOn(computer, _)) => vec![MenuItem::Header("Runs on".into()), MenuItem::Entry(MenuEntry::new(computer.clone()).icon(IconName::Computer).checked(true))],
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
                let live = state.live;
                let client = match &source {
                    Some(source) => state.computers.as_ref().and_then(|computers| computers.client(&source.key)),
                    None => Some(state.client.clone()),
                };
                let this = again.borrow().as_ref().and_then(Weak::upgrade);
                let failed = {
                    let this = this.clone();
                    move |words: String| match this.clone() {
                        Some(read) => MenuItem::retry(words, move |window, cx| read(window, cx)),
                        None => MenuItem::Failed(words.into()),
                    }
                };
                let Some(client) = client else {
                    let status = failed(source_error.clone());
                    menu.update(cx, |menu, cx| menu.set_items(with(heading(), status), cx));
                    return;
                };
                if live {
                    menu.update(cx, |menu, cx| menu.set_items(with(heading(), MenuItem::Loading("Looking for your computers…".into())), cx));
                }
                let (source_client, target_for_read) = (client.clone(), target.clone());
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
                            let can = |place: &Place| place.ok && place.confirm.is_some();
                            // One reason for every computer (the thing moved is busy, say): said once, over
                            // them, rather than under each.
                            let shared = list.places.first().filter(|_| list.places.len() > 1 && list.places.iter().all(|place| !can(place)))
                                .map(why)
                                .filter(|first| list.places.iter().all(|place| why(place) == *first));
                            if let Some(shared) = &shared {
                                items.push(failed(shared.clone()));
                            }
                            for place in list.places {
                                let mut entry = MenuEntry::new(if here.as_ref() == Some(&place.key) { crate::launch::HERE.to_owned() } else { place.name.clone() }).icon(IconName::Computer);
                                if place.ok && place.confirm.is_some() {
                                    let (view, return_to) = (view.clone(), return_to.clone());
                                    let choice = Choice {
                                        client: source_client.clone(),
                                        target: target.clone(),
                                        place,
                                        project: project.clone(),
                                        along: None,
                                    };
                                    entry = entry.on_select(move |window, cx| {
                                        view.update(cx, |view, cx| {
                                            view.ask_choice(choice.clone(), return_to.clone(), window, cx)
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
                                .spawn(async move { client.move_places(&target_for_read) })
                                .await;
                            weak.update(cx, |menu, cx| fill(result, menu, cx)).ok();
                            // (Kept to here, so its Try Again can still run it.)
                            drop(this);
                        })
                        .detach();
                } else {
                    let result = client.move_places(&target_for_read);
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
            along: None,
        };
        self.ask_choice(choice, return_to, window, cx);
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
            self.ask_trip(choice, cx);
            return;
        }
        self.confirm = Some(choice);
        self.return_to = return_to;
        let focus = self.focus.clone();
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    /// A project's session: asked over its message box where there's something to choose or
    /// something stops; else it goes at once, and can be called off there.
    fn ask_trip(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let target = choice.target.clone();
        self.notices.retain(|notice| notice.target() != &target);
        let asking = Asking { choice, others: true, env: false };
        let project = asking.project();
        if project.env.is_some() || project.sessions.iter().any(|other| other.working) || asking.stops().next().is_some() {
            self.asking.insert(target, asking);
            cx.notify();
            return;
        }
        self.leave(asking, cx);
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

    pub(crate) fn is_coming(&self, target: &Target) -> bool {
        self.coming.contains(target)
    }

    /// Brings `target` home, as picking its home in Runs on does: read afresh at `client`, the
    /// computer it's on, then asked about or gone at once.
    pub(crate) fn bring_home(&mut self, target: &Target, home: &kuvo_box::project_place::Home, client: BoxClient, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy(target) || !self.coming.insert(target.clone()) {
            return;
        }
        cx.notify();
        let (item, reads) = (target.clone(), client.clone());
        let fallback = Place { key: home.computer.clone(), name: home.name.clone(), ok: false, why: None, confirm: None, home: true };
        let done = move |view: &mut Self, answer: kuvo_box::Result<Places>, window: &mut Window, cx: &mut Context<Self>| {
            view.coming.remove(&item);
            let (project, place, why) = match answer {
                Ok(list) => (list.project, list.places.into_iter().find(|place| place.home), None),
                Err(error) => (None, None, Some(words(&error, "Couldn’t check how it can come home. Check the connection and try again."))),
            };
            let place = place.unwrap_or(fallback);
            let choice = Choice { client, target: item, place, project, along: None };
            if choice.place.ok && choice.place.confirm.is_some() {
                view.ask_choice(choice, window.focused(cx), window, cx);
                return;
            }
            let why = why.or_else(|| choice.place.why.clone()).unwrap_or_else(|| format!("{} can’t take it now. Try again in a moment.", choice.place.name));
            view.trips.insert(choice.target.clone(), choice.clone());
            view.failed(choice, Some("It couldn’t come home".into()), why, cx);
        };
        let target = target.clone();
        if !self.live {
            done(self, reads.move_places(&target), window, cx);
            return;
        }
        self._tasks.retain(|task| !task.is_ready());
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { reads.move_places(&target) }).await;
            this.update_in(cx, |view, window, cx| done(view, answer, window, cx)).ok();
        }));
    }

    pub(crate) fn is_canceling(&self, target: &Target) -> bool {
        self.canceling.contains(target)
    }

    /// Calls the trip off, asked of `client`, the computer it's leaving. Refused (it's starting
    /// there already): it goes on, and its phase says so.
    pub(crate) fn cancel(&mut self, target: &Target, client: BoxClient, cx: &mut Context<Self>) {
        let Some(id) = self.moving(target).filter(|moving| moving.can_cancel()).map(|moving| moving.id.clone()) else { return };
        if !self.canceling.insert(target.clone()) {
            return;
        }
        cx.notify();
        let (target, asked) = (target.clone(), id.clone());
        let done = move |view: &mut Self, answer: kuvo_box::Result<()>, cx: &mut Context<Self>| {
            view.canceling.remove(&target);
            if answer.is_ok() {
                // (The person ended it themselves: there's nothing more to say.)
                view.pending.remove(&target);
                view.trips.remove(&target);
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

    pub(crate) fn asking(&self, target: &Target) -> Option<&Asking> {
        self.asking.get(target)
    }

    pub(crate) fn tick(&mut self, target: &Target, change: impl FnOnce(&mut Asking), cx: &mut Context<Self>) {
        if let Some(asking) = self.asking.get_mut(target) {
            change(asking);
            cx.notify();
        }
    }

    /// The question's answer: goes with what's ticked, or stays.
    pub fn answer(&mut self, target: &Target, goes: bool, cx: &mut Context<Self>) {
        let Some(asking) = self.asking.remove(target) else { return };
        if goes {
            self.leave(asking, cx);
        }
        cx.notify();
    }

    fn leave(&mut self, asking: Asking, cx: &mut Context<Self>) {
        let along = asking.along();
        self.start(Choice { along: Some(along), ..asking.choice }, cx);
    }

    fn close_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm = None;
        if let Some(focus) = self.return_to.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.confirm.take() else {
            return;
        };
        self.close_confirm(window, cx);
        self.start(choice, cx);
    }

    fn start(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let target = &choice.target;
        if self.busy(target) {
            return;
        }
        self.notices.retain(|notice| notice.target() != target);
        self.retrying = None;
        self.pending.insert(target.clone(), None);
        if choice.along.is_some() {
            self.trips.insert(target.clone(), choice.clone());
        } else {
            self.trips.remove(target);
        }
        let (client, to, along) = (choice.client.clone(), choice.place.key.clone(), choice.along.clone());
        if !self.live {
            match client.begin_move(target, &to, along.as_ref()) {
                Ok(accepted) => {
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
        self._tasks.retain(|task| !task.is_ready());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let worker = cx.background_executor().clone();
            let (source, item) = (client.clone(), target.clone());
            let id = match worker
                .spawn(async move { source.begin_move(&item, &to, along.as_ref()) })
                .await
            {
                Ok(accepted) => {
                    let id = accepted.moving.id.clone();
                    if this
                        .update(cx, |view, cx| {
                            view.pending.insert(target.clone(), Some(accepted.moving));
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
                            delay = Duration::from_secs(2);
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
        if error
            .refusal()
            .is_some_and(|refusal| (400..500).contains(&refusal.status))
        {
            self.failed(
                choice,
                None,
                words(
                    error,
                    "The source computer declined the move. Check the connection and try again.",
                ),
                cx,
            );
        } else {
            self.tracking_problem(&choice.target, "Kuvo couldn’t confirm that the move started. Check both computers before trying again.", cx);
        }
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
            } => {
                self.pending.remove(target);
                self.remove_progress(&moved.id);
                self.notices.push(Notice::Done {
                    moved,
                    target: target.clone(),
                    title,
                    message,
                    note,
                });
                cx.emit(MoveFinished(target.clone()));
                cx.notify();
                false
            }
            Receipt::Failed { title, message } => {
                if let Some(Some(moving)) = self.pending.remove(target) {
                    self.remove_progress(&moving.id);
                }
                self.failed(choice.clone(), title, message, cx);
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

    fn failed(&mut self, choice: Choice, title: Option<String>, message: String, cx: &mut Context<Self>) {
        self.pending.remove(&choice.target);
        self.notices
            .retain(|notice| notice.target() != &choice.target);
        self.notices.push(Notice::Failed { choice, title, message });
        cx.notify();
    }

    fn retry(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        if self.retrying.is_some() {
            return;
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
                Ok(list) => list
                    .places
                    .into_iter()
                    .find(|fresh| fresh.key == choice.place.key),
                Err(error) => {
                    view.failed(
                        choice,
                        None,
                        words(
                            &error,
                            "Couldn’t check this computer. Check the connection and try again.",
                        ),
                        cx,
                    );
                    return;
                }
            };
            match fresh {
                Some(place) if place.ok && place.confirm.is_some() => {
                    view.notices.retain(|notice| notice.target() != &choice.target);
                    // (What goes along was chosen already: it goes again with the same.)
                    if choice.along.is_some() {
                        view.start(Choice { place, ..choice }, cx);
                        return;
                    }
                    view.ask_choice(Choice { place, ..choice }, window.focused(cx), window, cx);
                }
                Some(place) => {
                    let message = place
                        .why
                        .clone()
                        .unwrap_or_else(|| "This computer needs a newer version of Kuvo for this move. It updates by itself: try again once it has.".into());
                    view.failed(Choice { place, ..choice }, None, message, cx);
                }
                None => view.failed(
                    choice,
                    None,
                    "That computer isn’t on the list anymore. Open Move to… to choose another."
                        .into(),
                    cx,
                ),
            }
        };
        if self.live {
            self.retrying = Some(cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { client.move_places(&item) })
                    .await;
                this.update_in(cx, |view, window, cx| done(view, result, window, cx))
                    .ok();
            }));
            cx.notify();
        } else {
            done(self, client.move_places(&item), window, cx);
        }
    }
}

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

    /// Its notices as rows of the title bar's notifications, newest first, each with its one action.
    pub fn listed(this: &Entity<Self>, cx: &App) -> Vec<AnyElement> {
        let view = this.read(cx);
        let retrying = view.retrying.is_some();
        view.notices
            .iter()
            .rev()
            .filter(|notice| view.in_bell(notice))
            .map(|notice| match notice {
                Notice::Done { moved, target, title, message, note } => {
                    let (computer, target, this) = (moved.to.clone(), target.clone(), this.clone());
                    let label = moved.place.as_ref().map(|name| format!("Open on {name}")).unwrap_or_else(|| "Open on the other computer".into());
                    kuvo_ui::Notice::listed("move-done", kuvo_ui::Tone::Info, title.as_ref().unwrap_or(message).clone())
                        .icon(IconName::Check)
                        .detail_opt(title.as_ref().map(|_| message).or(note.as_ref()).cloned())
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
                Notice::Failed { choice, title, message } => {
                    let (choice, this) = (choice.clone(), this.clone());
                    kuvo_ui::Notice::listed("move-failed", kuvo_ui::Tone::Error, title.clone().unwrap_or_else(|| "Couldn’t move".into()))
                        .detail(message.clone())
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

impl Render for MovesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prompt = self
            .confirm
            .as_ref()
            .and_then(|choice| choice.place.confirm.clone())
            .map(|confirm| {
                // (Moving destroys nothing: its button is the primary one.)
                let card = kuvo_ui::ConfirmDialog::new("move-confirm", confirm.title, confirm.label)
                    .message(confirm.message)
                    .calm(true)
                    .width(kuvo_ui::ModalWidth::Medium)
                    .button_ids("move-cancel", "move-go")
                    .track_focus(&self.focus)
                    .on_cancel(crate::overlay::closing(cx, |view: &mut Self, window, cx| view.close_confirm(window, cx)))
                    .on_confirm(crate::overlay::closing(cx, |view: &mut Self, window, cx| view.submit(window, cx)));
                sheet(card.into_any_element(), crate::overlay::closing(cx, |view: &mut Self, window, cx| view.close_confirm(window, cx)), cx)
            });

        div().absolute().inset_0().children(prompt)
    }
}
