//! Pinning a bot or a group chat on top of the Bots list, and its place there: from a row's menu,
//! by dragging, and with the keyboard. What's pinned is the box's, the same on every computer; a
//! change shows at once and is sent in the order it was made.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use gpui::{Div, KeyBinding, Stateful, WeakEntity, actions};
use kuvo_box::bots::{PINS, Pins};
use kuvo_ui::row::{NARROW_FACE, PinnedFaces, pin_place};
use kuvo_ui::{IconName, Notice, TOAST_STAYS, Toast, Tone, menu::PopoverMenuHandle};

use super::bot_list::{Entry, Listing};
use super::*;

actions!(pins, [MoveEarlier, MoveLater]);

/// The key context of a pinned face.
const FACE_KEYS: &str = "PinnedFace";
/// How far it's dragged before the place that opened under the pointer takes it: let go where it
/// was taken up, nothing changes.
const TAKEN: Pixels = px(28.);
const FULL: &str = "Nine are pinned. Unpin one first.";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("alt-left", MoveEarlier, Some(FACE_KEYS)),
        KeyBinding::new("alt-right", MoveLater, Some(FACE_KEYS)),
    ]);
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Change {
    /// Pinned, or its pin moved: in front of `before`, or last.
    Pin { id: String, before: Option<String> },
    Unpin(String),
}

impl Change {
    fn on(&self, order: &mut Vec<String>) {
        match self {
            Self::Pin { id, before } => {
                order.retain(|each| each != id);
                let at = before.as_ref().and_then(|before| order.iter().position(|each| each == before)).unwrap_or(order.len());
                order.insert(at, id.clone());
            }
            Self::Unpin(id) => order.retain(|each| each != id),
        }
    }

    fn send(&self, client: &BoxClient) -> kuvo_box::Result<Pins> {
        match self {
            Self::Pin { id, before } => client.pin(id, before.as_deref()),
            Self::Unpin(id) => client.unpin(id),
        }
    }
}

pub(crate) fn pin_menu(items: Vec<MenuItem>, cx: &mut App) -> gpui::Entity<Menu> {
    cx.new(|cx| {
        let mut menu = Menu::new(cx).width(px(220.));
        menu.set_items(items, cx);
        menu
    })
}

#[derive(Default)]
pub(super) struct PinChanges {
    /// Positions only, while Kuvo is restarting. Never used to make a change.
    last_order: Option<Vec<String>>,
    /// Made here and not answered yet, the first being sent.
    changes: VecDeque<Change>,
    sending: Option<Task<()>>,
    failed: Option<String>,
    /// The main computer said to be waited for, until it's caught up.
    told: Option<String>,
    toast: Option<(usize, String)>,
    _toast_goes: Option<Task<()>>,
    toasts: usize,
    /// What's dragged now, while it is.
    dragged: Rc<RefCell<Option<WeakEntity<Dragged>>>>,
    /// Each row's own menu, so "Move to…" can open in its place.
    menus: RefCell<HashMap<String, PopoverMenuHandle>>,
}

/// What a drag carries: a bot or a group chat, pinned or not.
#[derive(Clone)]
struct Drag {
    id: String,
    pinned: bool,
}

/// It under the pointer, while it's dragged.
struct Dragged {
    drag: Drag,
    name: String,
    look: Option<Look>,
    /// Where it was taken up.
    from: gpui::Point<Pixels>,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = &cx.theme().colors;
        div()
            .debug_selector(|| "pin-dragged".into())
            .flex().items_center().gap(space::S2).pl(space::S1_5).pr(space::S3).py(space::S1)
            .rounded(radius::PILL).bg(c.elevated).border_1().border_color(c.border).shadow(cx.theme().elevated_shadow())
            .text_role(TextRole::RowTitle).text_color(c.text)
            .children(self.look.as_ref().map(|look| crate::bot_face::still_bot_face(&self.drag.id, look, NARROW_FACE)))
            .child(div().max_w(px(160.)).truncate().py(space::S0_5).child(self.name.clone()))
    }
}

impl AreaView {
    /// Whether the box keeps pins. COMPAT(2027-06-24): one from before `bots.pins` doesn't, and none are offered.
    fn keeps_pins(&self) -> bool {
        self.client.advertises(PINS)
    }

    fn pins_said(&self) -> Option<&Pins> {
        ready(&self.bots).and_then(|bots| bots.pins.as_ref()).filter(|_| self.has_fresh_bots() && self.keeps_pins())
    }

    /// What's pinned, by id, with the changes on their way.
    pub(crate) fn pin_order(&self) -> Vec<String> {
        let mut order = self.pins_said().map(|pins| pins.order.clone())
            .or_else(|| self.kept_order().cloned()).unwrap_or_default();
        for change in &self.pins.changes {
            change.on(&mut order);
        }
        order
    }

    fn kept_order(&self) -> Option<&Vec<String>> {
        // An omitted list says nothing about removal. A present, empty list unpins everyone.
        self.pins.last_order.as_ref().filter(|_| self.client.gate() == kuvo_box::Gate::Unknown || self.keeps_pins())
    }

    /// The key of the pinned one in place `at`, as its face picks it.
    pub(crate) fn pinned_key(&self, at: usize, cx: &App) -> Option<String> {
        match self.listing(cx)?.pinned.into_iter().nth(at)? {
            super::bot_list::Pinned::Entry(entry) => Some(entry.key),
            super::bot_list::Pinned::Coming(_) => None,
        }
    }

    fn full(&self) -> bool {
        self.pins_said().is_some_and(|pins| self.pin_order().len() >= pins.most)
    }

    fn change_pins(&mut self, change: Change, cx: &mut Context<Self>) {
        if self.client.gate().is_held() || self.pins_said().is_none() {
            return;
        }
        let before = self.pin_order();
        let mut after = before.clone();
        change.on(&mut after);
        if before == after {
            return;
        }
        self.pins.failed = None;
        self.pins.changes.push_back(change);
        if self.pins.sending.is_none() {
            self.send_pins(cx);
        }
        cx.notify();
    }

    fn send_pins(&mut self, cx: &mut Context<Self>) {
        while let Some(change) = self.pins.changes.front().cloned() {
            let client = self.client.clone();
            if self.live {
                self.pins.sending = Some(cx.spawn(async move |this, cx| {
                    let answer = cx.background_executor().spawn(async move { change.send(&client) }).await;
                    this.update(cx, |this, cx| {
                        this.pins.sending = None;
                        this.take_pins(answer, cx);
                        this.send_pins(cx);
                    }).ok();
                }));
                return;
            }
            let answer = change.send(&client);
            self.take_pins(answer, cx);
        }
    }

    fn take_pins(&mut self, answer: kuvo_box::Result<Pins>, cx: &mut Context<Self>) {
        match answer {
            Ok(pins) => {
                self.pins.last_order = Some(pins.order.clone());
                let done = match self.pins.changes.pop_front() {
                    Some(Change::Unpin(_)) => "Unpinned",
                    Some(Change::Pin { id, .. }) if self.pins_said().is_some_and(|before| before.order.contains(&id)) => "Moved",
                    _ => "Pinned",
                };
                if let Reading::Ready(bots) = &mut self.bots {
                    bots.pins = Some(pins);
                }
                self.say_waiting(done, cx);
            }
            Err(error) => {
                // (Those after it were made on top of it.)
                self.pins.changes.clear();
                self.pins.failed = Some(kuvo_box::accounts::said(&error));
            }
        }
        cx.notify();
    }

    /// Said once after a change, not at each, until the main computer has caught up.
    fn say_waiting(&mut self, done: &str, cx: &mut Context<Self>) {
        let Some(waiting) = self.pins_said().and_then(|pins| pins.waiting.clone()) else { return };
        if self.pins.told.as_ref() == Some(&waiting.computer) {
            return;
        }
        let then = if waiting.updates { "has updated Kuvo" } else { "is back" };
        let words = format!("{done} here. Your other computers follow when {} {then}.", waiting.computer);
        self.pins.told = Some(waiting.computer);
        self.pins.toasts += 1;
        self.pins.toast = Some((self.pins.toasts, words));
        self.pins._toast_goes = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_STAYS).await;
            this.update(cx, |this, cx| {
                this.pins.toast = None;
                cx.notify();
            }).ok();
        }));
    }

    /// As the box says its pins again: once nothing waits, the next wait is said again.
    pub(super) fn pins_heard(&mut self) {
        if let Some(pins) = self.pins_said() {
            self.pins.last_order = Some(pins.order.clone());
        } else if self.client.gate() != kuvo_box::Gate::Unknown && !self.keeps_pins() {
            self.pins.last_order = None;
        }
        if self.pins_said().is_some_and(|pins| pins.waiting.is_none()) {
            self.pins.told = None;
        }
    }

    pub(crate) fn pins_toast(&self) -> Option<Toast> {
        self.pins.toast.as_ref().map(|(n, words)| Toast::new(format!("pins-toast-{n}"), words.clone()))
    }

    fn pins_unread(&self) -> bool {
        self.keeps_pins() && ready(&self.bots).is_some() && self.pins_said().is_none() && self.kept_order().is_none()
    }

    /// The same where there's only room for its mark: what's wrong is said when it's pointed at.
    pub(super) fn narrow_problem(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (words, dismiss) = match (&self.pins.failed, &self.bots) {
            (Some(why), _) => (why.clone(), true),
            (None, Reading::Failed(why)) => (format!("Bots couldn’t be read. {why}"), false),
            _ if self.pins_unread() => ("What’s pinned couldn’t be read. The others are all below.".into(), false),
            _ => return None,
        };
        let then = if dismiss { "Press to dismiss." } else { "Press to try again." };
        let press = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
            if dismiss {
                this.pins.failed = None;
                cx.notify();
            } else {
                this.read_list(cx);
            }
        });
        let said = format!("{words} {then}");
        Some(div().debug_selector(|| "narrow-problem".into())
            .child(Button::icon_only("narrow-problem", IconName::Warning, said.clone()).ghost().size(ButtonSize::Row).tooltip(said).on_click(press)).into_any_element())
    }

    pub(super) fn pins_failed(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(why) = &self.pins.failed {
            let close = cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.pins.failed = None;
                cx.notify();
            });
            return Some(div().pb(space::S2).child(Notice::said("pins-not-changed", Tone::Error, why.clone())
                .trailing(Button::icon_only("pins-not-changed-close", IconName::Close, "Dismiss").ghost().size(ButtonSize::Small).on_click(close))).into_any_element());
        }
        self.pins_unread()
            .then(|| self.failed_list("pins-failed", "What’s pinned couldn’t be read", "The others are all below.", cx))
    }

    // MARK: Dragging

    /// What's dragged now, if it's one of the list's.
    fn dragging(&self, cx: &App) -> Option<(Drag, gpui::Point<Pixels>)> {
        let dragged = self.pins.dragged.borrow().as_ref()?.upgrade()?;
        let dragged = dragged.read(cx);
        cx.has_active_drag().then(|| (dragged.drag.clone(), dragged.from))
    }

    pub(super) fn draggable(&self, entry: &Entry, row: Stateful<Div>, pinned: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        if self.pins_said().is_none() || self.client.gate().is_held() {
            return row;
        }
        let (name, look, dragged) = (entry.name.clone(), entry.look().cloned(), self.pins.dragged.clone());
        let row = row.on_drag(Drag { id: entry.id.clone(), pinned }, move |drag, _, window, cx| {
            let from = window.mouse_position();
            let view = cx.new(|_| Dragged { drag: drag.clone(), name: name.clone(), look: look.clone(), from });
            *dragged.borrow_mut() = Some(view.downgrade());
            view
        });
        if !pinned {
            return row;
        }
        self.takes_drops(&entry.id, row, cx)
    }

    /// A pinned face: what's dropped on it takes its place.
    fn takes_drops(&self, id: &str, row: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let (onto, full, accent) = (id.to_owned(), self.full(), cx.theme().colors.accent);
        let takes = move |drag: &Drag| drag.id != onto && (drag.pinned || !full);
        let (over, onto) = (takes.clone(), id.to_owned());
        // (Never `can_drop`: a drop it refuses lets go without drawing the window again.)
        row.drag_over::<Drag>(move |cell, drag, _, _| if over(drag) { cell.border_1().border_color(accent) } else { cell })
            .on_drop(cx.listener(move |this, drag: &Drag, _, cx| {
                if takes(drag) {
                    this.drop_onto(drag, &onto, cx);
                }
                cx.notify();
            }))
    }

    /// Takes `onto`'s place: the others make room towards where it came from.
    fn drop_onto(&mut self, drag: &Drag, onto: &str, cx: &mut Context<Self>) {
        let order = self.pin_order();
        let at = |id: &str| order.iter().position(|each| each == id);
        let later = matches!((at(&drag.id), at(onto)), (Some(from), Some(to)) if from < to);
        let before = if later { at(onto).and_then(|to| order.get(to + 1)).cloned() } else { Some(onto.to_owned()) };
        self.change_pins(Change::Pin { id: drag.id.clone(), before }, cx);
    }

    /// The place that opens while something that isn't pinned is dragged.
    pub(super) fn pin_slot(&self, listing: &Listing, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (drag, from) = self.dragging(cx).filter(|(drag, _)| !drag.pinned && !self.full())?;
        if listing.pinned.iter().any(|pinned| pinned.id() == drag.id) {
            return None;
        }
        let accent = cx.theme().colors.accent;
        let taken = move |window: &Window| (window.mouse_position() - from).magnitude() >= f64::from(TAKEN);
        Some(div().id("pin-slot").debug_selector(|| "pin-slot".into()).grid().grid_cols(1).rounded(radius::POPOVER)
            .drag_over::<Drag>(move |slot, _, window, _| if taken(window) { slot.bg(accent.opacity(0.12)) } else { slot })
            .on_drop(cx.listener(move |this, drag: &Drag, window, cx| {
                if taken(window) {
                    this.change_pins(Change::Pin { id: drag.id.clone(), before: None }, cx);
                }
                // (Let go: the place closes either way.)
                cx.notify();
            }))
            .child(pin_place("Drop to pin", PinnedFaces::new(self.in_column.wide).face(), cx))
            .into_any_element())
    }

    /// The rest of the list: a pinned face dropped there is unpinned.
    pub(super) fn unpins(&self, list: Stateful<Div>, cx: &mut Context<Self>) -> AnyElement {
        let hover = cx.theme().colors.hover;
        list.rounded(radius::CARD)
            .drag_over::<Drag>(move |list, drag, _, _| if drag.pinned { list.bg(hover) } else { list })
            .on_drop(cx.listener(|this, drag: &Drag, _, cx| {
                if drag.pinned {
                    this.change_pins(Change::Unpin(drag.id.clone()), cx);
                }
                // (Let go of anything else, the place that opened for it closes.)
                cx.notify();
            }))
            .into_any_element()
    }

    // MARK: Keys and the menu

    /// One place earlier (-1) or later (1).
    fn shift_pin(&mut self, id: &str, by: isize, cx: &mut Context<Self>) {
        let mut order = self.pin_order();
        let Some(at) = order.iter().position(|each| each == id) else { return };
        let Some(to) = at.checked_add_signed(by).filter(|to| *to < order.len()) else { return };
        order.remove(at);
        self.change_pins(Change::Pin { id: id.to_owned(), before: order.get(to).cloned() }, cx);
    }

    /// The face of a pinned one that no list has yet: there's nothing to open, but it moves and is
    /// unpinned as the others are. A press opens its menu.
    pub(super) fn unlisted(&self, id: &str, face: Stateful<Div>, cx: &mut Context<Self>) -> AnyElement {
        let handle = self.pins.menus.borrow_mut().entry(id.to_owned()).or_default().clone();
        let menu = {
            let (view, id) = (cx.entity().downgrade(), id.to_owned());
            move |cx: &mut App| {
                let items = view.update(cx, |this, _| this.pin_items(&id, true, &view)).unwrap_or_default();
                pin_menu(items, cx)
            }
        };
        let face = self.takes_drops(id, self.pin_keys(id, face, cx), cx);
        let face = face.on_click({
            let (handle, menu) = (handle.clone(), menu.clone());
            move |_, window, cx| {
                let menu = menu(cx);
                handle.open(menu, window, cx);
            }
        });
        ContextMenuArea::new(SharedString::from(format!("bot-menu-{id}")), face, move |_, cx| menu(cx)).with_handle(handle).stretch().into_any_element()
    }

    pub(super) fn pin_keys(&self, id: &str, cell: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let (earlier, later) = (id.to_owned(), id.to_owned());
        cell.key_context(FACE_KEYS)
            .on_action(cx.listener(move |this, _: &MoveEarlier, _, cx| this.shift_pin(&earlier, -1, cx)))
            .on_action(cx.listener(move |this, _: &MoveLater, _, cx| this.shift_pin(&later, 1, cx)))
    }

    pub(super) fn with_menu(&self, entry: &Entry, row: impl IntoElement, pinned: bool, cx: &mut Context<Self>) -> AnyElement {
        let manages = entry.is_chat() && self.client.advertises(kuvo_box::group_chats::MANAGE_FEATURE);
        if self.pins_said().is_none() && entry.target.is_none() && !entry.has_settings && !manages {
            return row.into_any_element();
        }
        let handle = self.pins.menus.borrow_mut().entry(entry.key.clone()).or_default().clone();
        if let Some(workspace) = self.workspace.clone().filter(|_| manages) {
            let key = entry.key.clone();
            let area = ContextMenuArea::new(SharedString::from(format!("bot-menu-{key}")), row, move |window, cx| {
                let anchor = crate::session_menu::PopoverAnchor::Row(key.clone());
                let menu = workspace.update(cx, |workspace, cx| workspace.open_group_chat_menu(&key, anchor, window, cx));
                menu.unwrap_or_else(|_| pin_menu(Vec::new(), cx))
            }).with_handle(handle);
            return if pinned { area.stretch() } else { area }.into_any_element();
        }
        let view = cx.entity().downgrade();
        let (key, id, target, source, has_settings, chat) = (entry.key.clone(), entry.id.clone(), entry.target.clone(), entry.source.clone(), entry.has_settings, entry.is_chat());
        let area = ContextMenuArea::new(SharedString::from(format!("bot-menu-{key}")), row, {
            let handle = handle.clone();
            move |_, cx| {
                let items = view.update(cx, |this, _| {
                    let mut items = this.pin_items(&id, pinned, &view);
                    let mut others = Vec::new();
                    if let (Some(target), Some(moves)) = (target.clone(), this.moves.clone()) {
                        let (source, handle) = (source.clone(), handle.clone());
                        others.push(MenuItem::Entry(MenuEntry::new("Move to…").icon(IconName::Computer).on_select(move |window, cx| {
                            let menu = crate::moves::MovesView::menu_from(&moves, target.clone(), source.clone(), window, cx);
                            handle.open(menu, window, cx);
                        })));
                    }
                    if has_settings {
                        let (view, key) = (view.clone(), key.clone());
                        let label = if chat { "Group Chat Settings" } else { "Bot Settings" };
                        others.push(MenuItem::Entry(MenuEntry::new(label).icon(IconName::Settings).on_select(move |_, cx| {
                            view.update(cx, |_, cx| cx.emit(Go::BotSettings(key.clone()))).ok();
                        })));
                    }
                    if !items.is_empty() && !others.is_empty() {
                        items.push(MenuItem::Separator);
                    }
                    items.extend(others);
                    items
                }).unwrap_or_default();
                pin_menu(items, cx)
            }
        }).with_handle(handle);
        if pinned { area.stretch() } else { area }.into_any_element()
    }

    /// The pin of a group chat, by its row's key, for its menu.
    pub(crate) fn group_chat_pin(&self, key: &str, view: &gpui::Entity<Self>, cx: &App) -> Vec<MenuItem> {
        let Some(chat) = self.group_chat_row(key, cx) else { return Vec::new() };
        let id = chat.group_chat.id;
        self.pin_items(&id, self.pin_order().contains(&id), &view.downgrade())
    }

    fn pin_items(&self, id: &str, pinned: bool, view: &WeakEntity<Self>) -> Vec<MenuItem> {
        if self.pins_said().is_none() {
            return Vec::new();
        }
        let held = self.client.gate().is_held();
        let act = |act: Box<dyn Fn(&mut Self, &str, &mut Context<Self>)>| {
            let (view, id) = (view.clone(), id.to_owned());
            move |_: &mut Window, cx: &mut App| { view.update(cx, |this, cx| act(this, &id, cx)).ok(); }
        };
        if !pinned {
            let mut pin = MenuEntry::new("Pin").icon(IconName::Pin).disabled(held || self.full())
                .on_select(act(Box::new(|this, id, cx| this.change_pins(Change::Pin { id: id.to_owned(), before: None }, cx))));
            if self.full() {
                pin = pin.description(FULL);
            }
            return vec![MenuItem::Entry(pin)];
        }
        let order = self.pin_order();
        let at = order.iter().position(|each| each == id);
        vec![
            MenuItem::Entry(MenuEntry::new("Unpin").icon(IconName::Pin).disabled(held).on_select(act(Box::new(|this, id, cx| this.change_pins(Change::Unpin(id.to_owned()), cx))))),
            MenuItem::Entry(MenuEntry::new("Move Earlier").icon(IconName::ArrowLeft).shortcut("⌥←").disabled(held || at == Some(0)).on_select(act(Box::new(|this, id, cx| this.shift_pin(id, -1, cx))))),
            MenuItem::Entry(MenuEntry::new("Move Later").icon(IconName::ArrowRight).shortcut("⌥→").disabled(held || at.is_none_or(|at| at + 1 == order.len())).on_select(act(Box::new(|this, id, cx| this.shift_pin(id, 1, cx))))),
        ]
    }
}
