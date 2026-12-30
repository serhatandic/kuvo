//! Menus and popovers: a menu of actions, a dropdown that opens one from a button, a context
//! menu that opens where you right-click, hover cards and tooltips.
//!
//! A menu takes the keyboard while it's open: Up and Down move through the entries (skipping
//! headers, separators and disabled entries, and wrapping around), Return chooses, Escape or a
//! click outside closes it and gives focus back to where it was.

use std::{cell::{Cell, RefCell}, rc::Rc, time::Duration};

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, DismissEvent, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    ParentElement, Pixels, Point, Render, RenderOnce, ScrollHandle, SharedString, Size,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, actions, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    popover::{ROW_SIDE, Raised as _},
    anchor::{Placement, Popover, Side, choose_vertical_side},
    icon::{Icon, IconName, IconSize},
    small::spinner,
    theme::{
        APCA_BODY, APCA_FAINT, APCA_MARK, APCA_MUTED, ActiveTheme, StyledType, TypeSize,
        ensure_minimum_contrast, radius, space,
    },
};

actions!(menu, [SelectNext, SelectPrevious, Confirm, Dismiss]);

const CONTEXT: &str = "KuvoMenu";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("up", SelectPrevious, Some(CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(CONTEXT)),
        KeyBinding::new("space", Confirm, Some(CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
    ]);
}


type Leading = Rc<dyn Fn() -> AnyElement>;

/// The side of what [`MenuEntry::leading`] draws.
pub const LEADING_SIDE: Pixels = px(20.);

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
/// Told which entry is highlighted now (by its place among the menu's lines), or none.
type Highlighted = Rc<dyn Fn(Option<usize>, &mut App)>;

/// A small picture of a theme, where an entry's icon goes: its surface, edged, with its accent.
#[derive(Clone, Copy, Debug)]
pub struct Swatch {
    pub fill: Hsla,
    pub edge: Hsla,
    pub dot: Hsla,
}

/// The tallest a menu grows before it scrolls.
const MOST_HEIGHT: f32 = 420.;

/// One line of a menu.
pub enum MenuItem {
    Entry(MenuEntry),
    /// A group's heading: what the entries under it are ("Runs on").
    Header(SharedString),
    Separator,
    /// What it lists is still on its way ("Loading…"): [`crate::LoadingLabel::dense`].
    Loading(SharedString),
    /// It has nothing to list, or why there's nothing to do here ("No other computers yet."):
    /// [`crate::Empty::dense`].
    Empty(SharedString),
    /// What it lists couldn't be read, and why: [`crate::CouldntLoad::dense`], with nothing to try
    /// again (use [`MenuItem::retry`] where the menu can read it again).
    Failed(SharedString),
    /// What it lists couldn't be read, and why, with Try Again: it reads it again in place, the menu
    /// staying open (its caller shows Loading, then what it found).
    Retry(SharedString, Handler),
}

impl MenuItem {
    /// [`MenuItem::Retry`]: `words` and a Try Again that runs `again`.
    pub fn retry(words: impl Into<SharedString>, again: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        MenuItem::Retry(words.into(), Rc::new(again))
    }
}

pub struct MenuEntry {
    label: SharedString,
    detail: Option<SharedString>,
    description: Option<SharedString>,
    icon: Option<IconName>,
    /// A service's mark (a provider's), drawn bare where an icon goes.
    mark: Option<SharedString>,
    swatch: Option<Swatch>,
    /// Whatever is drawn first in the row, instead of an icon (a bot's face), at [`LEADING_SIDE`].
    leading: Option<Leading>,
    shortcut: Option<SharedString>,
    checked: bool,
    disabled: bool,
    loading: bool,
    muted: bool,
    destructive: bool,
    stays: bool,
    handler: Option<Handler>,
    submenu: Option<Vec<MenuItem>>,
}

impl MenuEntry {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            detail: None,
            description: None,
            icon: None,
            mark: None,
            swatch: None,
            leading: None,
            shortcut: None,
            checked: false,
            disabled: false,
            loading: false,
            muted: false,
            destructive: false,
            stays: false,
            handler: None,
            submenu: None,
        }
    }

    /// Opens another list inside the same popover, keeping its width and keyboard focus.
    pub fn submenu(mut self, items: Vec<MenuItem>) -> Self {
        self.submenu = Some(items);
        self.shortcut("›")
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// The mark of `service` (a provider's), bare where an icon goes; none if Kuvo has no mark for it.
    pub fn mark(mut self, service: impl Into<SharedString>) -> Self {
        self.mark = Some(service.into());
        self
    }

    /// Something drawn first in the row, up to `LEADING_SIDE` square (a bot's face), where an icon goes.
    pub fn leading(mut self, draw: impl Fn() -> AnyElement + 'static) -> Self {
        self.leading = Some(Rc::new(draw));
        self
    }

    /// A theme's picture, where an icon goes.
    pub fn swatch(mut self, swatch: Swatch) -> Self {
        self.swatch = Some(swatch);
        self
    }

    /// A second, quieter label after the first (a model's speed, a branch's ahead count).
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A description below the name, with room to wrap.
    pub fn description(mut self, words: impl Into<SharedString>) -> Self {
        self.description = Some(words.into());
        self
    }

    pub fn shortcut(mut self, keys: impl Into<SharedString>) -> Self {
        self.shortcut = Some(keys.into());
        self
    }

    /// Marks the current choice with a check.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// A quiet status row that can't be picked while the work is under way.
    pub fn loading(mut self) -> Self {
        self.disabled = true;
        self.loading = true;
        self
    }

    /// Drawn quiet, and still chosen: a computer that's away.
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// Drawn in the danger colour: deleting, stopping, signing out.
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    /// Leaves the menu open: a step that's often taken again (zooming in).
    pub fn stays(mut self) -> Self {
        self.stays = true;
        self
    }

    pub fn on_select(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.handler = Some(Rc::new(handler));
        self
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }
}

/// A theme's picture ([`Swatch`]), at an icon's size: its surface, edged, with its accent's dot.
pub fn swatch_drawn(swatch: Swatch) -> gpui::Div {
    let side = IconSize::Nav.pixels();
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(side)
        .rounded(radius::SMALL)
        .border_1()
        .border_color(swatch.edge)
        .bg(swatch.fill)
        .child(div().size(px(6.)).rounded(radius::PILL).bg(swatch.dot))
}

struct ParentMenu {
    items: Vec<MenuItem>,
    index: usize,
}

/// A menu. Build it with entries, then open it with a [`PopoverMenu`] or a [`ContextMenuArea`].
pub struct Menu {
    parents: Vec<ParentMenu>,
    items: Vec<MenuItem>,
    selected: Option<usize>,
    /// Whether the pointer made the highlight; only then does the pointer leaving clear it.
    selected_by_pointer: bool,
    focus: FocusHandle,
    width: Pixels,
    /// The check at the row's end rather than its start (Settings' menus).
    check_at_end: bool,
    scroll: ScrollHandle,
    _source: Option<Subscription>,
    highlighted: Option<Highlighted>,
}

impl EventEmitter<DismissEvent> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Menu {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { parents: Vec::new(), items: Vec::new(), selected: None, selected_by_pointer: false, focus: cx.focus_handle(), width: px(240.), check_at_end: false, scroll: ScrollHandle::new(), _source: None, highlighted: None }
    }

    pub fn entry(mut self, entry: MenuEntry) -> Self {
        self.items.push(MenuItem::Entry(entry));
        self
    }

    pub fn header(mut self, label: impl Into<SharedString>) -> Self {
        self.items.push(MenuItem::Header(label.into()));
        self
    }

    pub fn separator(mut self) -> Self {
        self.items.push(MenuItem::Separator);
        self
    }

    /// What it lists is still on its way.
    pub fn loading(mut self, words: impl Into<SharedString>) -> Self {
        self.items.push(MenuItem::Loading(words.into()));
        self
    }

    /// It has nothing to list.
    pub fn empty(mut self, words: impl Into<SharedString>) -> Self {
        self.items.push(MenuItem::Empty(words.into()));
        self
    }

    /// What it lists couldn't be read, and why.
    pub fn failed(mut self, words: impl Into<SharedString>) -> Self {
        self.items.push(MenuItem::Failed(words.into()));
        self
    }

    /// What it lists couldn't be read, and why, with a Try Again that reads it again.
    pub fn failed_retry(mut self, words: impl Into<SharedString>, again: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.items.push(MenuItem::retry(words, again));
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// Draws the check of the current choice at the end of its row.
    pub fn check_at_end(mut self) -> Self {
        self.check_at_end = true;
        self
    }

    /// Tells `highlighted` whenever the entry highlighted changes, by pointer or keys (by its place
    /// among the menu's lines), and none as the highlight goes or the menu closes, chosen or not
    /// (a theme being tried, put back).
    pub fn on_highlight(mut self, highlighted: impl Fn(Option<usize>, &mut App) + 'static, cx: &mut Context<Self>) -> Self {
        let highlighted: Highlighted = Rc::new(highlighted);
        let closed = highlighted.clone();
        cx.on_release(move |_, cx| closed(None, cx)).detach();
        self.highlighted = Some(highlighted);
        self
    }

    /// Highlights entry `ix` (none: no entry), telling whoever follows it.
    fn highlight(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != ix {
            self.selected = ix;
            if let Some(highlighted) = self.highlighted.clone() {
                highlighted(ix, cx);
            }
        }
        cx.notify();
    }

    /// Closes the menu: what follows its highlight hears none first.
    fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(highlighted) = self.highlighted.clone() {
            highlighted(None, cx);
        }
        cx.emit(DismissEvent);
    }

    /// Refreshes the open menu in place when its source changes what it shows.
    pub fn follow<T: 'static, S: PartialEq + 'static>(
        mut self,
        source: &Entity<T>,
        state: impl Fn(&T) -> S + 'static,
        items: impl Fn(&S) -> Vec<MenuItem> + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut shown = state(source.read(cx));
        self.items = items(&shown);
        self._source = Some(cx.observe(source, move |menu, source, cx| {
            let next = state(source.read(cx));
            if shown != next {
                // (The same rows again: the one that's highlighted stays so.)
                let (rows, at) = (menu.items.len(), (menu.selected, menu.selected_by_pointer));
                menu.set_items(items(&next), cx);
                if menu.items.len() == rows {
                    (menu.selected, menu.selected_by_pointer) = at;
                }
                shown = next;
            }
        }));
        self
    }

    /// Replaces the menu's items in place (used when items arrive asynchronously after opening).
    pub fn set_items(&mut self, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        self.parents.clear();
        self.items = items;
        self.selected = None;
        self.selected_by_pointer = false;
        cx.notify();
    }

    /// Highlights the first entry that can be chosen (as when a menu opens from the keyboard).
    pub fn highlight_first(&mut self, cx: &mut Context<Self>) {
        self.selected_by_pointer = false;
        self.highlight(self.step(None, 1), cx);
    }

    fn selectable(&self, ix: usize) -> bool {
        matches!(&self.items[ix], MenuItem::Entry(e) if !e.disabled)
    }

    fn step(&self, from: Option<usize>, by: isize) -> Option<usize> {
        let count = self.items.len() as isize;
        if count == 0 {
            return None;
        }
        let mut ix = from.map_or(if by > 0 { -1 } else { count }, |f| f as isize);
        for _ in 0..count {
            ix = (ix + by).rem_euclid(count);
            if self.selectable(ix as usize) {
                return Some(ix as usize);
            }
        }
        None
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.step(self.selected, 1);
        if let Some(ix) = next {
            self.scroll.scroll_to_item(ix);
        }
        self.selected_by_pointer = false;
        self.highlight(next, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let previous = self.step(self.selected, -1);
        if let Some(ix) = previous {
            self.scroll.scroll_to_item(ix);
        }
        self.selected_by_pointer = false;
        self.highlight(previous, cx);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.selected {
            self.choose(ix, window, cx);
        }
    }

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        if !self.back(cx) {
            self.close(cx);
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ParentMenu { items, index }) = self.parents.pop() else { return false };
        let mut children = std::mem::replace(&mut self.items, items);
        // The first row is the temporary way back for pointer users.
        children.remove(0);
        if let MenuItem::Entry(entry) = &mut self.items[index] {
            entry.submenu = Some(children);
        }
        self.selected_by_pointer = false;
        self.highlight(Some(index), cx);
        self.scroll.scroll_to_item(index);
        true
    }

    fn enter_submenu(&mut self, ix: usize, cx: &mut Context<Self>) -> bool {
        let MenuItem::Entry(entry) = &mut self.items[ix] else { return false };
        let Some(mut children) = entry.submenu.take() else { return false };
        children.insert(0, MenuItem::Entry(MenuEntry::new(format!("‹  {}", entry.label))));
        self.parents.push(ParentMenu { items: std::mem::replace(&mut self.items, children), index: ix });
        self.selected_by_pointer = false;
        self.highlight(self.step(Some(0), 1), cx);
        self.scroll.scroll_to_item(0);
        true
    }

    fn choose(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selectable(ix) {
            return;
        }
        if (ix == 0 && self.back(cx)) || self.enter_submenu(ix, cx) {
            return;
        }
        let handler = match &self.items[ix] {
            MenuItem::Entry(entry) => entry.handler.clone(),
            _ => None,
        };
        if !matches!(&self.items[ix], MenuItem::Entry(entry) if entry.stays) {
            self.close(cx);
        }
        if let Some(handler) = handler {
            handler(window, cx);
        }
    }
}

impl Render for Menu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = &theme.colors;
        // One leading column, shared by checks and icons (as in macOS menus), so every label in
        // a menu starts at the same place.
        let check_at_end = self.check_at_end;
        let mark = |entry: &MenuEntry| entry.mark.as_deref().and_then(crate::icon::provider_mark).map(|(service, path)| {
            let mark = crate::icon::Mark::new(path).icon_size(IconSize::Nav);
            match crate::icon::mark_color(service) {
                Some(color) => mark.color(color),
                None => mark,
            }
        });
        let has_leading = self.items.iter().any(|i| matches!(i, MenuItem::Entry(e) if (e.checked && !check_at_end) || e.icon.is_some() || e.swatch.is_some() || e.leading.is_some() || mark(e).is_some() || e.loading));
        let leading_side = if self.items.iter().any(|i| matches!(i, MenuItem::Entry(e) if e.leading.is_some())) { LEADING_SIDE } else { IconSize::Nav.pixels() };
        let rows = self.items.iter().enumerate().map(|(ix, item)| -> AnyElement {
            match item {
                MenuItem::Separator => crate::Divider::popover()
                    .my(space::S1)
                    .selector(format!("menu-divider-{ix}"))
                    .into_any_element(),
                MenuItem::Loading(words) => crate::LoadingLabel::new(("menu-loading", ix), words.clone()).dense().into_any_element(),
                MenuItem::Empty(words) => crate::Empty::new(("menu-empty", ix), words.clone()).selector(format!("menu-empty-{words}")).dense().into_any_element(),
                MenuItem::Failed(words) => crate::CouldntLoad::new(("menu-failed", ix), words.clone()).selector(format!("menu-failed-{words}")).dense().into_any_element(),
                MenuItem::Retry(words, again) => {
                    let again = again.clone();
                    crate::CouldntLoad::new(("menu-failed", ix), words.clone())
                        .selector(format!("menu-failed-{words}"))
                        .dense()
                        .on_retry(move |_, window, cx| again(window, cx))
                        .into_any_element()
                }
                MenuItem::Header(label) => div()
                    .debug_selector({ let selector = format!("menu-header-{label}"); move || selector })
                    .px(ROW_SIDE)
                    .pt(space::S2)
                    .pb(space::S1)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_faint)
                    .child(label.clone())
                    .into_any_element(),
                MenuItem::Entry(entry) => {
                    let selected = self.selected == Some(ix);
                    let row_bg = selected.then(|| c.elevated.blend(c.hover));
                    let on_row = |fg: Hsla, min: f32| match row_bg {
                        Some(bg) => ensure_minimum_contrast(fg, bg, min),
                        None => fg,
                    };
                    let (raw_color, label_floor) = if entry.loading {
                        (c.text_muted, APCA_MUTED)
                    } else if entry.disabled {
                        (c.text_faint, APCA_FAINT)
                    } else if entry.muted {
                        (c.text_muted, APCA_MUTED)
                    } else if entry.destructive {
                        (c.danger, APCA_MUTED)
                    } else {
                        (c.text, APCA_BODY)
                    };
                    let color = on_row(raw_color, label_floor);
                    let icon_color = on_row(
                        if entry.disabled { c.text_faint } else if entry.destructive { c.danger } else { c.text_muted },
                        if entry.disabled { APCA_FAINT } else { APCA_MUTED },
                    );
                    let description_color = on_row(c.text_muted, APCA_MUTED);
                    let faint_color = on_row(c.text_faint, APCA_FAINT);
                    let check_color = on_row(c.accent, APCA_MARK);
                    let selector = format!("menu-item-{}", entry.label);
                    let (description_selector, detail_selector) = (format!("{selector}-description"), format!("{selector}-detail"));
                    let (check_selector, mark_selector) = (format!("{selector}-check"), format!("{selector}-mark"));
                    div()
                        .debug_selector(move || selector)
                        .id(ix)
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .when(entry.description.is_none(), |d| d.h(px(30.)))
                        .when(entry.description.is_some(), |d| d.py(space::S1))
                        .flex_none()
                        .px(ROW_SIDE)
                        .rounded(radius::NAV)
                        .text_ui(TypeSize::Small)
                        .text_color(color)
                        .when(selected, |d| d.bg(c.hover))
                        .when(!entry.disabled, |d| {
                            d.cursor_pointer()
                                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    if *hovered && this.selected != Some(ix) {
                                        this.selected_by_pointer = true;
                                        this.highlight(Some(ix), cx);
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| this.choose(ix, window, cx)))
                        })
                        .when(has_leading, |d| {
                            let leading: Option<AnyElement> = if entry.checked && !check_at_end {
                                let selector = check_selector.clone();
                                Some(div().debug_selector(move || selector).child(Icon::new(IconName::Check).size(IconSize::Nav).color(check_color)).into_any_element())
                            } else if let Some(draw) = &entry.leading {
                                Some(draw())
                            } else if let Some(swatch) = entry.swatch {
                                Some(swatch_drawn(swatch).into_any_element())
                            } else if let Some(mark) = mark(entry) {
                                Some(div().debug_selector(move || mark_selector).child(mark).into_any_element())
                            } else {
                                let icon_selector = format!("menu-item-{}-icon", entry.label);
                                entry.icon.map(|i| div().debug_selector(move || icon_selector).child(Icon::new(i).size(IconSize::Nav).color(icon_color)).into_any_element())
                            };
                            d.child(div().flex().justify_center().w(leading_side).flex_none()
                                .debug_selector(move || format!("menu-leading-{ix}"))
                                .children(entry.loading.then(|| spinner(("menu-loading", ix), IconSize::Nav, description_color)))
                                .children(leading.filter(|_| !entry.loading)))
                        })
                        .child(div().flex_1().min_w_0().flex().flex_col()
                            .debug_selector(move || format!("menu-label-{ix}"))
                            .child(div().min_w_0().when(entry.description.is_none(), |d| d.truncate()).child(entry.label.clone()))
                            .children(entry.description.clone().map(|words| {
                                div().min_w_0().debug_selector(move || description_selector).text_color(description_color).child(words)
                            })))
                        // (A long detail gives way too, so neither pushes the other out of the menu.)
                        .children(entry.detail.clone().map(|d| {
                                let selector = format!("{detail_selector}-{d}");
                                div().debug_selector(move || selector).min_w_0().max_w(gpui::relative(0.6)).truncate().text_color(faint_color).child(d)
                            }))
                        .children(entry.shortcut.clone().map(|k| {
                            div().flex_none().text_ui(TypeSize::Caption).text_color(faint_color).child(crate::button::keys_said(k))
                        }))
                        // (A column at the end, so the labels keep their width whichever is checked.)
                        .when(check_at_end, |d| {
                            d.child(div().flex().w(IconSize::Nav.pixels()).flex_none().children(entry.checked.then(|| {
                                div().debug_selector(move || check_selector).child(Icon::new(IconName::Check).size(IconSize::Nav).color(check_color))
                            })))
                        })
                        .into_any_element()
                }
            }
        });
        div()
            .id("menu")
            .debug_selector(|| "menu".into())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::dismiss))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.modified() { return; }
                let handled = match event.keystroke.key.as_str() {
                    "right" => this.selected.is_some_and(|ix| this.enter_submenu(ix, cx)),
                    "left" => this.back(cx),
                    _ => false,
                };
                if handled { cx.stop_propagation(); }
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.selected_by_pointer && this.selected.is_some() {
                    this.highlight(None, cx);
                }
            }))
            .occlude()
            .flex()
            .flex_col()
            .w(self.width)
            .popover_surface(cx)
            // A long one (every time zone) scrolls inside itself, never off the window.
            .max_h(px(MOST_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(rows)
    }
}

/// What a popover can show: a [`Menu`], or a view of its own (a picker) that takes the keyboard
/// while it's open and says when it's done with [`DismissEvent`].
pub trait ManagedView: Focusable + EventEmitter<DismissEvent> + Render {}
impl<T: Focusable + EventEmitter<DismissEvent> + Render> ManagedView for T {}

/// Opens a menu from code (a shortcut, or the gallery's shot) and tells whether one is open.
#[derive(Clone, Default)]
pub struct PopoverMenuHandle(Rc<RefCell<Option<OpenMenu>>>);

struct OpenMenu {
    view: AnyView,
    focus: FocusHandle,
    /// What had focus before any menu opened here; it gets focus back when the menu closes.
    return_to: Option<FocusHandle>,
    _dismissed: Subscription,
}

impl PopoverMenuHandle {
    pub fn is_open(&self) -> bool {
        self.0.borrow().is_some()
    }

    pub fn menu(&self) -> Option<Entity<Menu>> {
        self.0.borrow().as_ref().and_then(|open| open.view.clone().downcast::<Menu>().ok())
    }

    /// What's open, a menu or a view of its own.
    pub fn view(&self) -> Option<AnyView> {
        self.0.borrow().as_ref().map(|open| open.view.clone())
    }

    /// Shows `menu`, giving it the keyboard. When it closes, focus goes back to what had it
    /// before: if that was another menu (a second right-click, or one dropdown opened while
    /// another was open), to what that menu was going to give focus back to.
    pub fn open<V: ManagedView>(&self, menu: Entity<V>, window: &mut Window, cx: &mut App) {
        let replaced = self.0.borrow_mut().take();
        let focused = window.focused(cx);
        let return_to = match replaced {
            Some(open) => {
                OpenMenus::remove(&open.focus, cx);
                open.return_to
            }
            None => OpenMenus::return_target(focused, cx),
        };
        let menu_focus = menu.focus_handle(cx);
        OpenMenus::add(menu_focus.clone(), return_to.clone(), cx);
        let dismissed = {
            let slot = Rc::downgrade(&self.0);
            let menu_focus = menu_focus.clone();
            let return_to = return_to.clone();
            window.subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                if let Some(slot) = slot.upgrade() {
                    slot.borrow_mut().take();
                }
                OpenMenus::remove(&menu_focus, cx);
                // Leave focus alone if the chosen entry moved it on purpose (a rename field) or
                // a press outside put it somewhere else.
                let menu_kept_focus = menu_focus.contains_focused(window, cx) || window.focused(cx).is_none();
                if let (true, Some(target)) = (menu_kept_focus, &return_to) {
                    window.focus(target, cx);
                }
                window.refresh();
            })
        };
        *self.0.borrow_mut() = Some(OpenMenu { view: menu.into(), focus: menu_focus.clone(), return_to, _dismissed: dismissed });
        // The menu is painted through `deferred`, so its element only exists after the next
        // frame; focusing it before then would land nowhere.
        window.defer(cx, move |window, cx| window.focus(&menu_focus, cx));
        window.refresh();
    }

    /// Closes the menu without choosing, giving focus back if the menu had it.
    pub fn close(&self, window: &mut Window, cx: &mut App) {
        let open = self.0.borrow_mut().take();
        if let Some(open) = open {
            let menu_focus = open.focus.clone();
            OpenMenus::remove(&menu_focus, cx);
            if menu_focus.contains_focused(window, cx)
                && let Some(target) = &open.return_to {
                    window.focus(target, cx);
                }
        }
        window.refresh();
    }
}

/// The menus open in the app, each with where it gives focus back. A menu opened while another
/// has focus takes over that one's place to return to, rather than the other menu, which is
/// about to close.
#[derive(Default)]
struct OpenMenus(Vec<(gpui::WeakFocusHandle, Option<FocusHandle>)>);

impl gpui::Global for OpenMenus {}

impl OpenMenus {
    fn return_target(focused: Option<FocusHandle>, cx: &mut App) -> Option<FocusHandle> {
        let focused = focused?;
        let menus = cx.default_global::<OpenMenus>();
        match menus.0.iter().find(|(menu, _)| menu == &focused) {
            Some((_, return_to)) => return_to.clone(),
            None => Some(focused),
        }
    }

    fn add(menu: FocusHandle, return_to: Option<FocusHandle>, cx: &mut App) {
        let menus = cx.default_global::<OpenMenus>();
        menus.0.retain(|(open, _)| open.upgrade().is_some());
        menus.0.push((menu.downgrade(), return_to));
    }

    fn remove(menu: &FocusHandle, cx: &mut App) {
        cx.default_global::<OpenMenus>().0.retain(|(open, _)| open != menu && open.upgrade().is_some());
    }
}

/// Where the trigger of a card it opens was drawn this frame (a bell, a chip), for the card's
/// press outside: a press on the trigger is the trigger's own, which closes the card, not a press
/// outside that closes it for the trigger's click to open it again. Made with the two as they're
/// drawn: the trigger's bounds are kept as it's laid out, before any press reaches the card.
#[derive(Clone, Default)]
pub struct OwnTrigger(Rc<Cell<Option<Bounds<Pixels>>>>);

impl OwnTrigger {
    pub fn new() -> Self {
        Self::default()
    }

    /// `trigger`, its bounds kept as it's drawn.
    pub fn around(&self, trigger: impl IntoElement) -> gpui::Div {
        let kept = self.0.clone();
        div().relative().child(trigger).child(gpui::canvas(move |bounds, _, _| kept.set(Some(bounds)), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
    }

    /// Whether `at` is on the trigger.
    pub fn holds(&self, at: Point<Pixels>) -> bool {
        self.0.get().is_some_and(|bounds| bounds.contains(&at))
    }

    /// The card's press outside (`on_mouse_down_out`): `close`, unless it's on the trigger.
    pub fn outside(&self, close: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static {
        let trigger = self.clone();
        move |event, window, cx| {
            if !trigger.holds(event.position) {
                close(event, window, cx);
            }
        }
    }
}

type MenuBuilder = Rc<dyn Fn(&mut Window, &mut App) -> Entity<Menu>>;
/// Makes what a popover shows and opens it with the handle.
type Opener = Rc<dyn Fn(&PopoverMenuHandle, &mut Window, &mut App)>;

enum Trigger {
    Element(AnyElement),
    Button(Box<crate::Button>),
    Row(Box<crate::ListRow>),
}

/// A dropdown: a trigger (usually a button) and the menu it opens from itself, by the rule in
/// [`crate::anchor`]: below it at its leading edge, unless told otherwise.
#[derive(IntoElement)]
pub struct PopoverMenu {
    id: ElementId,
    trigger: Trigger,
    menu: Opener,
    handle: Option<PopoverMenuHandle>,
    align_right: bool,
    align_center: bool,
    above: bool,
    centered: bool,
    fill: bool,
    shrinks: bool,
}

impl PopoverMenu {
    pub fn new(
        id: impl Into<ElementId>,
        trigger: impl IntoElement,
        menu: impl Fn(&mut Window, &mut App) -> Entity<Menu> + 'static,
    ) -> Self {
        Self::view(id, trigger, menu)
    }

    /// A popover of a view of its own (a picker), made only as it opens.
    pub fn view<V: ManagedView>(id: impl Into<ElementId>, trigger: impl IntoElement, view: impl Fn(&mut Window, &mut App) -> Entity<V> + 'static) -> Self {
        Self::view_for(id.into(), Trigger::Element(trigger.into_any_element()), view)
    }

    /// A button trigger that also opens with Enter and Space.
    pub fn button<V: ManagedView>(id: impl Into<ElementId>, button: crate::Button, view: impl Fn(&mut Window, &mut App) -> Entity<V> + 'static) -> Self {
        Self::view_for(id.into(), Trigger::Button(Box::new(button)), view)
    }

    /// A row of a card that's pressed whole and opens it (one that asks which first, before it adds
    /// it): it fills its card, and opens with Enter and Space too.
    pub fn row(id: impl Into<ElementId>, row: crate::ListRow, menu: impl Fn(&mut Window, &mut App) -> Entity<Menu> + 'static) -> Self {
        Self::view_for(id.into(), Trigger::Row(Box::new(row)), menu).fill()
    }

    fn view_for<V: ManagedView>(id: ElementId, trigger: Trigger, view: impl Fn(&mut Window, &mut App) -> Entity<V> + 'static) -> Self {
        let menu: Opener = Rc::new(move |handle, window, cx| {
            let view = view(window, cx);
            handle.open(view, window, cx);
        });
        Self { id, trigger, menu, handle: None, align_right: false, align_center: false, above: false, centered: false, fill: false, shrinks: false }
    }

    /// Opens above the trigger (a composer's control, at the window's foot).
    pub fn above(mut self) -> Self {
        self.above = true;
        self
    }

    /// Centred on the row it's in, rather than at its top (a toolbar's controls of other heights).
    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    /// Takes the available width, so the trigger can size itself to the parent.
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    /// Its trigger gives up room to what's beside it in a tight row, rather than pushing it out
    /// (the composer's model chip, which truncates).
    pub fn shrinks(mut self) -> Self {
        self.shrinks = true;
        self
    }

    pub fn with_handle(mut self, handle: PopoverMenuHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Lines the menu up with the trigger's trailing edge (a trigger at the end of a bar or row).
    pub fn align_right(mut self) -> Self {
        self.align_right = true;
        self
    }

    /// Its middle on the trigger's (a face in the middle of a page).
    pub fn align_center(mut self) -> Self {
        self.align_center = true;
        self
    }
}

impl RenderOnce for PopoverMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = self.handle.unwrap_or_else(|| {
            window.use_keyed_state(self.id.clone(), cx, |_, _| PopoverMenuHandle::default()).read(cx).clone()
        });
        let open = handle.view();
        let builder = self.menu.clone();
        let toggle = handle.clone();
        // (A press of the pointer is the wrapper's, below.)
        let by_key = {
            let (handle, build) = (handle.clone(), self.menu.clone());
            move |event: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                if event.is_keyboard() {
                    if handle.is_open() {
                        handle.close(window, cx);
                    } else {
                        build(&handle, window, cx);
                    }
                    cx.stop_propagation();
                }
            }
        };
        let trigger = match self.trigger {
            Trigger::Button(button) => button.menu_open(open.is_some()).on_click(by_key).into_any_element(),
            Trigger::Row(row) => row.on_click(by_key).into_any_element(),
            Trigger::Element(element) => element,
        };
        let placement = match (self.above, self.align_right) {
            (false, false) => Placement::below(),
            (false, true) => Placement::below().align_end(),
            (true, false) => Placement::above(),
            (true, true) => Placement::above().align_end(),
        };
        let placement = if self.align_center { placement.align_center() } else { placement };
        div()
            .id(self.id)
            .relative()
            .flex()
            .when(!self.shrinks, |d| d.flex_none())
            .when(self.shrinks, |d| d.flex_shrink_1().min_w_0())
            .when(self.fill, |d| d.w_full().min_w_0())
            .when(!self.centered, |d| d.self_start())
            .when(self.centered, |d| d.self_center())
            // A press on the trigger while the menu is open closes it, rather than closing on
            // the press and opening again on the release.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                // The press mustn't move focus: the menu is about to take it.
                window.prevent_default();
                if toggle.is_open() {
                    toggle.close(window, cx);
                    cx.stop_propagation();
                } else {
                    builder(&toggle, window, cx);
                }
            })
            .child(trigger)
            .children(open.map(|menu| Popover::new(("menu-motion", menu.entity_id().as_u64()), placement, menu)))
    }
}

/// The menu key, or Shift+F10.
pub fn asks_for_menu(event: &gpui::KeyDownEvent) -> bool {
    let keys = &event.keystroke;
    keys.key == "menu" || (keys.key == "f10" && keys.modifiers.shift)
}

/// An area that opens a menu where it's right-clicked, or under what it holds with the menu key (or
/// Shift+F10) while the keyboard is on it.
#[derive(IntoElement)]
pub struct ContextMenuArea {
    id: ElementId,
    child: AnyElement,
    menu: MenuBuilder,
    handle: Option<PopoverMenuHandle>,
    fill: bool,
    stretch: bool,
}

#[derive(Clone, Default)]
struct ContextState {
    at: Rc<Cell<Option<Point<Pixels>>>>,
    /// Where what it holds was last drawn.
    around: Rc<Cell<Option<Bounds<Pixels>>>>,
    handle: PopoverMenuHandle,
}

impl ContextMenuArea {
    pub fn new(
        id: impl Into<ElementId>,
        child: impl IntoElement,
        menu: impl Fn(&mut Window, &mut App) -> Entity<Menu> + 'static,
    ) -> Self {
        Self { id: id.into(), child: child.into_any_element(), menu: Rc::new(menu), handle: None, fill: false, stretch: false }
    }

    pub fn with_handle(mut self, handle: PopoverMenuHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Takes all the room it's given (around a list that fills its place).
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    /// What it holds can grow to its height (around a cell as tall as those beside it).
    pub fn stretch(mut self) -> Self {
        self.stretch = true;
        self
    }
}

impl RenderOnce for ContextMenuArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| ContextState::default()).read(cx).clone();
        let handle = self.handle.unwrap_or_else(|| state.handle.clone());
        let open = handle.view();
        let beside = |around: Bounds<Pixels>| around.origin + gpui::point(space::S6, around.size.height - space::S2);
        // (One opened by a press, through its handle, hangs from what it's of.)
        if open.is_none() {
            state.at.set(None);
        }
        let at = state.at.get().or_else(|| state.around.get().map(beside));
        let show = {
            let builder = self.menu.clone();
            let place = state.at.clone();
            move |at: Point<Pixels>, window: &mut Window, cx: &mut App| {
                place.set(Some(at));
                let menu = builder(window, cx);
                handle.open(menu, window, cx);
                cx.stop_propagation();
            }
        };
        let by_key = show.clone();
        let (measured, around) = (state.around.clone(), state.around.clone());
        div()
            .on_children_prepainted(move |children, _, _| measured.set(children.first().copied()))
            .id(self.id)
            .when(self.fill, |d| d.size_full())
            .when(self.stretch, |d| d.flex().flex_col())
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                window.prevent_default();
                show(event.position, window, cx);
            })
            .on_key_down(move |event, window, cx| {
                if let Some(around) = around.get().filter(|_| asks_for_menu(event)) {
                    by_key(beside(around), window, cx);
                }
            })
            .child(self.child)
            .children(open.zip(at).map(|(menu, at)| Popover::at(("context-menu-motion", menu.entity_id().as_u64()), at, menu)))
    }
}


/// Draws what a popover shows.
type Builder = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;
/// A hover card: richer than a tooltip (a person, a session, a file), shown after the pointer
/// rests on its trigger, and kept open while the pointer moves onto it.
pub struct HoverCard {
    build: Builder,
}

impl HoverCard {
    pub fn new(build: impl Fn(&mut Window, &mut App) -> AnyElement + 'static) -> Self {
        Self { build: Box::new(build) }
    }

    /// The view GPUI's hoverable tooltip shows.
    pub fn build(self, cx: &mut App) -> AnyView {
        cx.new(|_| self).into()
    }
}

impl Render for HoverCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = (self.build)(window, cx);
        hover_card_frame(content, cx)
    }
}

/// The card a hover card's content sits in, a little below the pointer; it takes the pointer's
/// clicks itself, so what's under it isn't reached.
pub fn hover_card_frame(content: impl IntoElement, cx: &App) -> impl IntoElement {
    div().occlude().pt(space::S1_5).child(card_frame(content, cx))
}

/// A card over the window (a hover card, a ring's card), raised. What holds it takes the pointer's
/// clicks (`occlude`), so what's under it isn't reached.
pub fn card_frame(content: impl IntoElement, cx: &App) -> gpui::Div {
    crate::popover::card(cx).child(content)
}

type HoverViewBuilder = Rc<dyn Fn(&mut Window, &mut App) -> AnyView>;

#[derive(Default)]
struct HoverPopoverState {
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    trigger_hovered: bool,
    card_hovered: bool,
    open: Option<(AnyView, Side)>,
    pending: Option<Task<()>>,
}

/// A hover-triggered popover card anchored to its trigger via [`Popover`]. Before opening the
/// first frame, it decides above vs below from the trigger's measured bounds and viewport room
/// ([`choose_vertical_side`]) and locks that side so async content growth never flips the card.
#[derive(IntoElement)]
pub struct HoverPopover {
    id: ElementId,
    trigger: AnyElement,
    build: HoverViewBuilder,
    delay: Duration,
    expected_height: Pixels,
    fill: bool,
    priority: usize,
}

impl HoverPopover {
    pub fn new(
        id: impl Into<ElementId>,
        trigger: impl IntoElement,
        build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            trigger: trigger.into_any_element(),
            build: Rc::new(build),
            delay: Duration::from_millis(300),
            expected_height: px(240.),
            fill: false,
            priority: 2,
        }
    }

    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Estimated full height of the card (including async content) used before Frame 1 to decide
    /// whether to open below or above the trigger.
    pub fn expected_height(mut self, height: Pixels) -> Self {
        self.expected_height = height;
        self
    }

    /// Takes the parent's full width (for full-width rows such as linked-item rows).
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    pub fn priority(mut self, priority: usize) -> Self {
        self.priority = priority;
        self
    }
}

const HOVER_CLOSE_GRACE: Duration = Duration::from_millis(80);

fn schedule_hover_close(
    state: &mut HoverPopoverState,
    window: &mut Window,
    cx: &mut Context<HoverPopoverState>,
) {
    if state.trigger_hovered || state.card_hovered {
        return;
    }
    if state.open.is_none() {
        state.pending = None;
        return;
    }
    state.pending = Some(cx.spawn_in(window, async move |this, cx| {
        cx.background_executor().timer(HOVER_CLOSE_GRACE).await;
        this.update_in(cx, |state, window, _| {
            if !state.trigger_hovered && !state.card_hovered {
                state.open = None;
                state.pending = None;
                window.refresh();
            }
        })
        .ok();
    }));
}

impl RenderOnce for HoverPopover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| HoverPopoverState::default());
        let (measured, open) = {
            let s = state.read(cx);
            (s.trigger_bounds.clone(), s.open.clone())
        };
        let on_trigger_hover = {
            let state = state.clone();
            let build = self.build.clone();
            let delay = self.delay;
            let expected_height = self.expected_height;
            move |hovered: &bool, window: &mut Window, cx: &mut App| {
                let hovered = *hovered;
                state.update(cx, |s, cx| {
                    s.trigger_hovered = hovered;
                    if hovered {
                        if s.open.is_some() {
                            s.pending = None;
                            return;
                        }
                        let build = build.clone();
                        s.pending = Some(cx.spawn_in(window, async move |this, cx| {
                            cx.background_executor().timer(delay).await;
                            this.update_in(cx, |state, window, cx| {
                                if !state.trigger_hovered || state.open.is_some() {
                                    return;
                                }
                                let viewport = Bounds { origin: Point::default(), size: window.viewport_size() }
                                    .inset(window.client_inset().unwrap_or(px(0.)));
                                let trigger = state.trigger_bounds.get().unwrap_or_else(|| Bounds {
                                    origin: window.mouse_position(),
                                    size: Size::default(),
                                });
                                let side = choose_vertical_side(trigger, viewport, expected_height, space::S1_5);
                                let view = build(window, cx);
                                state.open = Some((view, side));
                                state.pending = None;
                                window.refresh();
                            })
                            .ok();
                        }));
                    } else {
                        schedule_hover_close(s, window, cx);
                    }
                });
            }
        };
        let on_trigger_down = {
            let state = state.clone();
            move |_: &gpui::MouseDownEvent, window: &mut Window, cx: &mut App| {
                state.update(cx, |s, _| {
                    s.pending = None;
                    if s.open.take().is_some() {
                        window.refresh();
                    }
                });
            }
        };
        let popover = open.map(|(view, side)| {
            let placement = match side {
                Side::Above => Placement::above(),
                _ => Placement::below(),
            }
            .flush()
            .lock_side();
            let card_state = state.clone();
            let id_num = view.entity_id().as_u64();
            let card = div()
                .id(("hover-popover-card", id_num))
                .occlude()
                .when(side == Side::Below, |d| d.pt(space::S1_5))
                .when(side == Side::Above, |d| d.pb(space::S1_5))
                .on_hover(move |hovered, window, cx| {
                    let hovered = *hovered;
                    card_state.update(cx, |s, cx| {
                        s.card_hovered = hovered;
                        if hovered {
                            s.pending = None;
                        } else {
                            schedule_hover_close(s, window, cx);
                        }
                    });
                })
                .child(view);
            Popover::new(("hover-popover-motion", id_num), placement, card).priority(self.priority)
        });
        div()
            .on_children_prepainted(move |children, _, _| {
                if let Some(bounds) = children.first() {
                    measured.set(Some(*bounds));
                }
            })
            .id(self.id)
            .relative()
            .flex()
            .min_w_0()
            .max_w_full()
            .when(self.fill, |d| d.w_full())
            .on_hover(on_trigger_hover)
            .on_mouse_down(MouseButton::Left, on_trigger_down)
            .child(self.trigger)
            .children(popover)
    }
}

/// A tooltip: a short label (and an optional shortcut, or a few more words under it) in a small
/// capsule, shown after the pointer rests.
pub struct Tooltip {
    text: SharedString,
    literal: bool,
    shortcut: Option<SharedString>,
    detail: Option<SharedString>,
}

impl Tooltip {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), literal: false, shortcut: None, detail: None }
    }

    /// Show a shortened name in full. Symbols in page titles and file names aren't shortcuts.
    pub fn label(text: SharedString) -> Self {
        Self { text, literal: true, shortcut: None, detail: None }
    }

    /// What else there is to say, under the label, on up to three lines.
    pub fn detail(mut self, words: impl Into<SharedString>) -> Self {
        self.detail = Some(words.into()).filter(|words: &SharedString| !words.is_empty());
        self
    }

    pub fn shortcut(mut self, keys: impl Into<SharedString>) -> Self {
        self.shortcut = Some(keys.into());
        self
    }

    pub fn build(self, cx: &mut App) -> AnyView {
        cx.new(|_| self).into()
    }
}

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.detail.clone() {
            Some(detail) => tooltip_with_detail(self.text.clone(), detail, cx).into_any_element(),
            None => tooltip_line(self.text.clone(), self.shortcut.clone(), self.literal, cx).into_any_element(),
        }
    }
}

/// How a tooltip looks; also used to draw one in place (the gallery).
pub fn tooltip_frame(text: SharedString, shortcut: Option<SharedString>, cx: &App) -> impl IntoElement {
    tooltip_line(text, shortcut, false, cx)
}

fn tooltip_line(text: SharedString, shortcut: Option<SharedString>, literal: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let selector = text.clone();
    div().debug_selector(move || format!("tooltip-{selector}")).pl(px(4.)).pt(px(6.)).child(
        div()
            .when(literal, |d| d.max_w(px(360.)))
            .flex()
            .items_center()
            .gap(space::S2)
            .px(space::S2)
            .py(space::S1)
            .rounded(radius::NAV)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(theme.elevated_shadow())
            .text_ui(TypeSize::Caption)
            .text_color(c.text)
            // (Keys in its words as this system writes them: "⌘⌫" is "Ctrl+Backspace" off a Mac.)
            .child(if literal {
                div().min_w_0().child(text).into_any_element()
            } else {
                crate::button::keys_said(text).into_any_element()
            })
            .children(shortcut.map(crate::keys::KeyCap::new)),
    )
}

/// How a tooltip with more to say than its label looks ([`Tooltip::detail`]).
pub fn tooltip_with_detail(text: SharedString, detail: SharedString, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let (selector, more) = (text.clone(), detail.clone());
    div().debug_selector(move || format!("tooltip-{selector}")).pl(px(4.)).pt(px(6.)).child(
        div()
            .debug_selector(move || format!("tooltip-detail-{more}"))
            .max_w(px(260.))
            .px(px(10.))
            .py(space::S1_5)
            .rounded(radius::NAV)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(theme.elevated_shadow())
            .text_ui(TypeSize::Caption)
            .child(div().semibold().text_color(c.text).child(text))
            .child(div().line_clamp(3).text_color(c.text_muted).child(detail)),
    )
}
