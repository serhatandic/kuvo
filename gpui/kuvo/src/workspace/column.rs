//! The one column at the window's left: your bots and group chats, your sessions under them, and at
//! its foot the Work Queue, your accounts' rings and the way to everything else. Settings' own list
//! takes its place while Settings is open. Dragged narrow it's a strip of faces.

use kuvo_ui::{
    Button, ButtonSize, IconName, IconSize, TextRole, Toast,
    menu::{MenuEntry, PopoverMenu},
    row::NavRow,
    small::status_dot,
    theme::space,
};

use super::*;
use crate::areas::{InColumn, Marked};
use crate::bot_face::layer::FaceLayer;
use crate::rings::Shape;

/// The rings' room in the foot's row: what its two buttons and the gaps leave them, and what the
/// way to computers from Kuvo takes of it, where that's offered.
const BESIDE_RINGS: Pixels = px(92.);
const BESIDE_RINGS_CLOUD: Pixels = px(34.);

/// The column's list, as a view of its own: drawn again when the window's own state changes or
/// something in the list does.
pub(super) struct ListView {
    workspace: gpui::WeakEntity<Workspace>,
    faces: FaceLayer,
}

/// The list and the layer over it that its live faces are drawn on.
pub(super) struct ColumnList {
    view: Entity<ListView>,
    pub(super) faces: FaceLayer,
    _follows: Subscription,
}

impl ColumnList {
    pub(super) fn new(cx: &mut Context<Workspace>) -> Self {
        let (workspace, faces) = (cx.weak_entity(), FaceLayer::new(cx));
        let view = cx.new(|_| ListView { workspace, faces: faces.clone() });
        let _follows = cx.observe_self(|this, cx| this.list.view.update(cx, |_, cx| cx.notify()));
        Self { view, faces, _follows }
    }
}

impl Render for ListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.faces.clear();
        div().size_full().children(self.workspace.update(cx, |workspace, cx| workspace.list(window, cx)).ok())
    }
}

impl Workspace {
    /// The column, `width` wide, under the title bar.
    pub(super) fn draw_column(&mut self, width: Pixels, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let content = if self.settings_in_column() { self.settings_column(cx) } else { self.list_column(width, window, cx) };
        div()
            .id("area-sidebar")
            .debug_selector(|| "area-sidebar".into())
            .track_focus(&self.column_focus)
            .relative()
            .w(width)
            .h_full()
            .flex_none()
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .child(content)
            .child(self.sidebar_handle(width, cx))
            .into_any_element()
    }

    /// Settings' list, with the way back over it.
    fn settings_column(&self, cx: &mut Context<Self>) -> AnyElement {
        let back = NavRow::new("leave-settings", "Settings")
            .said("Go back")
            .icon(IconName::ArrowLeft)
            .strong()
            .on_click(cx.listener(|this, _, window, cx| this.leave_settings(window, cx)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().debug_selector(|| "leave-settings".into()).flex_none().px(space::S2).pt(space::S2).child(back))
            .child(div().flex_1().min_h_0().w_full().children(self.area_view(Area::Settings).cloned()))
            .into_any_element()
    }

    /// The bots' rows and the sessions': what scrolls in the column.
    fn list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.list_drawn += 1;
        let c = cx.theme().colors.clone();
        let (narrow, width) = (self.layout.compact, self.layout.sidebar.unwrap_or_default());
        let beside = if narrow { space::S1 } else { space::S2 };
        // (Its own right edge is a line.)
        let wide = width - beside * 2. - px(1.);
        let bots = self.area_view(Area::Bots).cloned();
        if let Some(view) = &bots {
            let marked = match self.area {
                Area::Bots => Marked::Picked,
                // (Its session is open, and in the strip nothing else says so.)
                Area::Sessions if narrow => Marked::Bot(self.opened().and_then(|id| self.listing.facts(id)).and_then(|facts| facts.bot.clone())),
                _ => Marked::Bot(None),
            };
            // (A session's is on its own row.)
            let popover = self.session_menu.active_popover.as_ref().and_then(|popover| match popover.anchor() {
                PopoverAnchor::Row(key) if crate::group_chats::reference(key).is_some() => Some((key.clone(), popover.view())),
                _ => None,
            });
            view.update(cx, |view, cx| view.set_in_column(InColumn { narrow, wide, marked, popover }, cx));
        }
        let walks = self.marks_walked(&self.list_focus, window, cx);
        let sessions = if narrow { Vec::new() } else { sidebar::rows(self, walks, cx) };
        let gap = (!sessions.is_empty()).then(|| div().h(px(1.)).m(space::S2).bg(c.border));
        // (One element: the sessions' own are counted from the one after it, `show_line`.)
        let head = div()
            .w_full()
            .children(bots)
            .children(gap);
        div()
            .id("column-list")
            .debug_selector(|| "sidebar-lists".into())
            .key_context(sidebar::CONTEXT)
            .role(gpui::Role::List)
            .aria_label("Bots and sessions")
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|this, event, window, cx| this.tab_in_column(event, window, cx)))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .px(beside)
            .pt(space::S2)
            .pb(space::S3)
            .map(|list| Self::walks(list, cx))
            .child(head)
            .children(sessions)
            .into_any_element()
    }

    fn list_column(&mut self, width: Pixels, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let narrow = self.layout.compact;
        // (As it was last drawn while nothing in it changed: a face that moves over it, or the line of
        // the chat beside it, doesn't lay it out again.)
        let list = gpui::AnyView::from(self.list.view.clone()).cached(gpui::StyleRefinement::default().size_full());
        let buttons = narrow.then(|| {
            div().flex_none().flex().flex_col().items_center().gap(space::S1).pt(space::S2).children(self.column_buttons(true, cx))
        });
        let toast = if narrow { None } else { self.column_toast(cx) };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(buttons)
            .children(if narrow { None } else { sidebar::action_error(self, false, cx) })
            .child(div().relative().flex_1().min_h_0().w_full().child(list).child(self.list.faces.over()).children(toast))
            .children(self.offer_card(narrow, cx))
            .child(self.column_foot(width, narrow, window, cx))
            .into_any_element()
    }

    /// The live faces over the list as they were last painted: whose, where, and what of the list
    /// could be seen. For tests.
    #[cfg(feature = "stand-in")]
    #[doc(hidden)]
    pub fn faces_painted(&self) -> Vec<(String, gpui::Bounds<Pixels>, gpui::Bounds<Pixels>)> {
        self.list.faces.painted()
    }

    /// How often the list was laid out: for tests.
    #[doc(hidden)]
    pub fn list_drawn(&self) -> usize {
        self.list_drawn
    }

    /// Search and +: at the column's end of the title bar, or on top of the narrow strip (`plain`).
    pub(crate) fn column_buttons(&self, plain: bool, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let waits = self.sidebar_shown() && self.waiting_out_of_sight();
        let search = Button::icon_only("open-search", IconName::Search, "Search")
            .map(|button| if plain { button.ghost().size(ButtonSize::Row) } else { button.soft().pill().icon_size(IconSize::Medium) })
            .tooltip(if waits { "Search · A session is waiting on you" } else { "Search" })
            .when(waits, |button| button.accessible_name("Search, a session is waiting on you").dot(cx.theme().colors.warning))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_quick_search(window, cx);
            }));
        let reached = self.area_view(Area::Bots).is_some_and(|view| view.read(cx).has_fresh_bots());
        let search = div().debug_selector(|| "open-search".into()).child(search);
        [crate::shot_points::capture("open-search".into(), search).into_any_element(), crate::new_menu::button(&self.client, reached, plain)]
    }

    /// Whether a session waits on you and its row can't be seen: scrolled away, or not listed at all
    /// in the narrow strip and beside Settings.
    pub(crate) fn waiting_out_of_sight(&self) -> bool {
        if self.listing.needs_you().is_empty() {
            return false;
        }
        if self.layout.compact || self.settings_in_column() {
            return true;
        }
        let seen = self.list_scroll.bounds();
        let on_top = sidebar::lines(self).iter().take_while(|line| line.is_on_top()).count();
        (0..on_top).filter_map(|ix| self.list_scroll.bounds_for_item(ix + 1)).any(|row| {
            let middle = row.center().y + self.list_scroll.offset().y;
            middle < seen.top() || middle > seen.bottom()
        })
    }

    /// Whether anything in the column wants you, for the button that brings it back; and whether
    /// that's only as last checked, while its computer can't say.
    pub(crate) fn waits_in_column(&self, cx: &App) -> Option<bool> {
        let (listed, queue) = (self.waiting.bots > 0 || self.waiting.sessions > 0, self.queue_badge() > 0);
        let certain = listed && !self.waiting_unconfirmed(Area::Sessions, cx) || queue && !self.waiting_unconfirmed(Area::Queue, cx);
        (listed || queue).then_some(!certain)
    }

    /// What was just done to a row, with Undo, or why it couldn't be, else what's new: at the list's foot. (Over the page,
    /// where the column has no room for words.)
    pub(super) fn column_toast(&self, cx: &mut Context<Self>) -> Option<Toast> {
        sidebar::archived_toast(self, cx).or_else(|| self.area_view(Area::Bots)?.read(cx).pins_toast()).or_else(|| self.news_toast(cx))
    }

    /// The offer of a computer from Kuvo, while nothing's rented and until it's closed.
    fn offer_card(&self, narrow: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let closed = crate::yours::now(cx).offer_closed;
        if narrow || !crate::plans::promo::foot_offered(self.account.read(cx), &self.computers, closed) {
            return None;
        }
        let from = self.account.read(cx).from_price()?;
        let (plans, close) = (cx.entity().downgrade(), cx.entity().downgrade());
        Some(crate::plans::promo::foot_card(
            &from,
            move |_, window, cx| {
                plans.update(cx, |workspace, cx| workspace.show_in_computers("plans", window, cx)).ok();
            },
            move |_, _, cx| {
                crate::yours::change(crate::yours::Change::OfferClosed, cx);
                close.update(cx, |_, cx| cx.notify()).ok();
            },
            cx,
        ))
    }

    // MARK: The foot

    fn column_foot(&mut self, width: Pixels, narrow: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let cloud = self.from_kuvo(cx);
        let beside = if cloud.is_some() { BESIDE_RINGS + BESIDE_RINGS_CLOUD } else { BESIDE_RINGS };
        let shape = if narrow { Shape::Strip } else { Shape::Row(width - beside) };
        self.rings.update(cx, |rings, cx| rings.set_shape(shape, cx));
        let rings = div().id("column-rings").child(self.rings.clone()).on_hover(cx.listener(|this, on: &bool, _, cx| {
            this.rings.update(cx, |rings, cx| rings.pointed_at(*on, cx));
        }));
        let more = self.more_places(narrow, window, cx);
        let settings = Button::icon_only("column-settings", IconName::Settings, "Settings").ghost().size(ButtonSize::Row).icon_size(IconSize::Medium)
            .tooltip("Settings").tooltip_keys("⌘,")
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        let settings = crate::shot_points::capture("column-settings".into(), div().debug_selector(|| "column-settings".into()).child(settings));
        if narrow {
            return div()
                .debug_selector(|| "column-foot".into())
                .flex_none().flex().flex_col().items_center().gap(space::S1).pt(space::S1_5).pb(space::S2)
                .children(self.coming(true, cx)).child(self.queue_button(cx)).child(rings).children(cloud).child(more).child(settings)
                .into_any_element();
        }
        div()
            .debug_selector(|| "column-foot".into())
            .flex_none()
            .border_t_1()
            .border_color(c.border)
            .px(space::S2)
            .pt(space::S1_5)
            .pb(space::S2)
            .children(self.coming(false, cx))
            .child(self.queue_row(cx))
            .child(
                div().flex().items_center().gap(space::S1_5).h(px(40.)).pt(space::S1).pl(space::S1)
                    .child(rings.flex_none())
                    .children(cloud)
                    .child(more.ml_auto())
                    .child(settings),
            )
            .into_any_element()
    }

    /// Computers from Kuvo, right after the rings: the way to Plans, wherever they're rented out (also
    /// while sales are paused: Plans says what's coming).
    fn from_kuvo(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !crate::plans::promo::rents(self.account.read(cx), &self.computers) {
            return None;
        }
        let button = Button::icon_only("column-cloud", IconName::Cloud, "Computers from Kuvo").ghost().size(ButtonSize::Row).icon_size(IconSize::Medium)
            .tooltip("Computers from Kuvo")
            .on_click(cx.listener(|this, _, window, cx| this.show_in_computers("plans", window, cx)));
        Some(crate::shot_points::capture("column-cloud".into(), div().debug_selector(|| "column-cloud".into()).child(button)).into_any_element())
    }

    /// How many items of the Work Queue need you, in words.
    fn queue_words(&self) -> Option<String> {
        match self.waiting.queue {
            0 => None,
            1 => Some("1 needs you".into()),
            n => Some(format!("{n} need you")),
        }
    }

    /// The Work Queue: how many of its items need you, with a dot while you haven't opened it since.
    fn queue_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (words, open, new) = (self.queue_words(), self.area == Area::Queue, self.queue_badge() > 0);
        // (As last checked, while its computer can't say: quieter, as the rings are.)
        let unconfirmed = self.waiting_unconfirmed(Area::Queue, cx);
        let said = match &words {
            Some(words) if unconfirmed => format!("{words} when last checked"),
            Some(words) => words.clone(),
            None => String::new(),
        };
        let trailing = div().flex().items_center().gap(space::S2)
            .when(unconfirmed && (words.is_some() || new), |end| end.debug_selector(|| "column-queue-unconfirmed".into()).opacity(0.5))
            .children(words.map(|words| div().debug_selector(|| "column-queue-words".into()).text_role(TextRole::Meta).text_color(c.text_faint).child(words)))
            .children(new.then(|| div().debug_selector(|| "column-queue-dot".into()).child(status_dot(c.warning))));
        let row = NavRow::new("column-queue", Area::Queue.name())
            .said(said)
            .icon(Area::Queue.icon())
            .trailing(trailing)
            .selected(open)
            .on_click(cx.listener(|this, _, window, cx| this.open_by_name(Area::Queue, window, cx)));
        crate::shot_points::capture("column-queue".into(), div().debug_selector(|| "column-queue".into()).child(row)).into_any_element()
    }

    /// The same in the narrow strip.
    fn queue_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let said = match self.queue_words() {
            Some(words) if self.waiting_unconfirmed(Area::Queue, cx) => format!("Work Queue · {words} when last checked"),
            Some(words) => format!("Work Queue · {words}"),
            None => Area::Queue.name().into(),
        };
        let button = Button::icon_only("column-queue", Area::Queue.icon(), said.clone()).ghost().size(ButtonSize::Medium).icon_size(IconSize::Large)
            .selected(self.area == Area::Queue)
            .tooltip(said)
            .when(self.queue_badge() > 0, |button| button.dot(cx.theme().colors.warning))
            .on_click(cx.listener(|this, _, window, cx| this.open_by_name(Area::Queue, window, cx)));
        div().debug_selector(|| "column-queue".into()).child(button).into_any_element()
    }

    /// ⋯: the places opened less often, and Help.
    fn more_places(&self, narrow: bool, _: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let gate = self.client.drawn_gate();
        let (library, market) = (gate.has("library"), gate.has("marketplace"));
        let here = [Area::Library, Area::Marketplace, Area::Insights, Area::WhatsNew].contains(&self.area);
        let button = Button::icon_only("column-more", IconName::More, "More places").ghost().size(ButtonSize::Row).icon_size(IconSize::Medium)
            .tooltip("More places").selected(here);
        let workspace = cx.entity().downgrade();
        let menu = PopoverMenu::button("column-more-menu", button, move |_, cx| {
            let open = |area: Area| {
                let workspace = workspace.clone();
                MenuEntry::new(area.name()).icon(area.icon()).shortcut(area.keys()).on_select(move |window, cx| {
                    workspace.update(cx, |workspace, cx| workspace.open_by_name(area, window, cx)).ok();
                })
            };
            let help = workspace.upgrade().map_or_else(Default::default, |this| crate::help::items(this.read(cx).help.as_ref(), workspace.clone()));
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(212.));
                if library {
                    menu = menu.entry(open(Area::Library));
                }
                if market {
                    menu = menu.entry(open(Area::Marketplace));
                }
                menu = menu.entry(open(Area::Insights)).separator();
                menu.entry(MenuEntry::new("Help").icon(IconName::Question).submenu(help))
            })
        })
        .above()
        .with_handle(self.more_menu.clone());
        let menu = if narrow { menu } else { menu.align_right() };
        div().child(crate::shot_points::capture("column-more".into(), div().debug_selector(|| "column-more".into()).child(menu)))
    }
}
