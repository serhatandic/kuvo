//! Desktop controls for Move to Computer. A workspace asks the computer that owns the item.

use std::{cell::RefCell, collections::HashMap, rc::{Rc, Weak}, time::Duration};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, Render, Styled, Task, Window, div, px,
};
use kuvo_box::moves::{Moves, Moving, Place, Places, Receipt, Target};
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
struct Choice {
    client: BoxClient,
    target: Target,
    place: Place,
}

enum Notice {
    Done {
        moved: Moving,
        target: Target,
        message: String,
        note: Option<String>,
    },
    Tracking {
        target: Target,
        message: &'static str,
    },
    Failed {
        choice: Choice,
        message: String,
    },
}

impl Notice {
    fn target(&self) -> &Target {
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

impl MovesView {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            client,
            computers: None,
            live,
            said: Moves::default(),
            pending: HashMap::new(),
            confirm: None,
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
                    Some(computer.clone()),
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
        let menu = Self::destination_menu(view, target, None, Some(computer), window, cx);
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

    fn destination_menu(
        view: &Entity<Self>,
        target: Target,
        source: Option<RemoteSource>,
        current: Option<String>,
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
        let heading = move || match &current {
            Some(computer) => MenuItem::Entry(MenuEntry::new(computer.clone()).checked(true)),
            None => MenuItem::Header("Move to…".into()),
        };
        let menu = cx.new(|cx| Menu::new(cx).width(px(320.)));
        if busy {
            let status = MenuItem::Loading(busy_words.unwrap_or_else(|| "Starting the move…".into()).into());
            menu.update(cx, |menu, cx| menu.set_items(vec![heading(), status], cx));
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
                    menu.update(cx, |menu, cx| menu.set_items(vec![heading(), status], cx));
                    return;
                };
                if live {
                    menu.update(cx, |menu, cx| menu.set_items(vec![heading(), MenuItem::Loading("Looking for your computers…".into())], cx));
                }
                let (source_client, target_for_read) = (client.clone(), target.clone());
                let (view, target, return_to, source_error) = (view.clone(), target.clone(), return_to.clone(), source_error.clone());
                let heading = heading.clone();
                let fill = move |result: kuvo_box::Result<Places>, menu: &mut Menu, cx: &mut Context<Menu>| {
                    let mut items = vec![heading()];
                    match result {
                        Ok(list) if list.places.is_empty() => {
                            items.push(MenuItem::Empty("No other computers yet.".into()))
                        }
                        Ok(list) => {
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
                                let mut entry = MenuEntry::new(place.name.clone()).icon(IconName::Computer);
                                if place.ok && place.confirm.is_some() {
                                    let (view, return_to) = (view.clone(), return_to.clone());
                                    let choice = Choice {
                                        client: source_client.clone(),
                                        target: target.clone(),
                                        place,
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
        self.confirm = Some(choice);
        self.return_to = return_to;
        let focus = self.focus.clone();
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        cx.notify();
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
        let target = &choice.target;
        if self.busy(target) {
            return;
        }
        self.notices.retain(|notice| notice.target() != target);
        self.retrying = None;
        self.pending.insert(target.clone(), None);
        let (client, to) = (choice.client.clone(), choice.place.key.clone());
        if !self.live {
            match client.begin_move(target, &to) {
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
                .spawn(async move { source.begin_move(&item, &to) })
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
                message,
                note,
            } => {
                self.pending.remove(target);
                self.remove_progress(&moved.id);
                self.notices.push(Notice::Done {
                    moved,
                    target: target.clone(),
                    message,
                    note,
                });
                cx.emit(MoveFinished(target.clone()));
                cx.notify();
                false
            }
            Receipt::Failed { message } => {
                if let Some(Some(moving)) = self.pending.remove(target) {
                    self.remove_progress(&moving.id);
                }
                self.failed(choice.clone(), message, cx);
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

    fn failed(&mut self, choice: Choice, message: String, cx: &mut Context<Self>) {
        self.pending.remove(&choice.target);
        self.notices
            .retain(|notice| notice.target() != &choice.target);
        self.notices.push(Notice::Failed { choice, message });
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
            if !matches!(view.notices.last(), Some(Notice::Failed { choice: failed, .. })
                if failed.target == choice.target && failed.place.key == choice.place.key)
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
                    view.notices.pop();
                    view.ask_choice(Choice { place, ..choice }, window.focused(cx), window, cx);
                }
                Some(place) => {
                    let message = place
                        .why
                        .clone()
                        .unwrap_or_else(|| "This computer needs a newer version of Kuvo for this move. It updates by itself: try again once it has.".into());
                    view.failed(Choice { place, ..choice }, message, cx);
                }
                None => view.failed(
                    choice,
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
        self.notices.len()
    }

    /// Seen in the notifications: what only said a move went through goes; what still needs you
    /// (one that failed, one that couldn't be followed) stays until it's done.
    pub fn seen(&mut self, cx: &mut Context<Self>) {
        let count = self.notices.len();
        self.notices.retain(|notice| !matches!(notice, Notice::Done { .. }));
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
            .map(|notice| match notice {
                Notice::Done { moved, target, message, note } => {
                    let (computer, target, this) = (moved.to.clone(), target.clone(), this.clone());
                    let label = moved.place.as_ref().map(|name| format!("Open on {name}")).unwrap_or_else(|| "Open on the other computer".into());
                    kuvo_ui::Notice::listed("move-done", kuvo_ui::Tone::Info, message.clone())
                        .icon(IconName::Check)
                        .detail_opt(note.clone())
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
                Notice::Failed { choice, message } => {
                    let (choice, this) = (choice.clone(), this.clone());
                    kuvo_ui::Notice::listed("move-failed", kuvo_ui::Tone::Error, "Couldn’t move")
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
