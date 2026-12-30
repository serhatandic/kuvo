//! The side panel, the Activity column and the window's docks and layout widths.

use super::*;
use super::fill::Filling;

pub(super) struct SidebarDrag {
    pub(super) from: Pixels,
    pub(super) initial: Pixels,
    pub(super) width: Pixels,
}

impl Workspace {
    // MARK: The side panel

    pub fn panel(&self) -> &Entity<SidePanel> {
        &self.panel
    }

    pub fn is_panel_open(&self) -> bool {
        self.panel_open
    }

    pub fn panel_width(&self) -> Pixels {
        self.panel_width
    }

    /// Opens or closes the side panel from its header button (or the View menu); its width stays as
    /// it was. In a window without room for it beside the Activity column, opening it closes Activity.
    pub fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.place_panel(cx);
        if !self.panel_open && self.activity.is_some() && !self.layout_widths(self.last_wide, cx).docks {
            self.activity_open = false;
            self.show_activity(cx);
        }
        self.set_panel_open(!self.panel_open, cx);
    }

    /// The side panel opened or closed, and nothing else: what's opened in it from elsewhere (a
    /// row of Activity, an agent, a link in the chat) leaves Activity open, the panel over the chat
    /// where the two don't fit side by side.
    fn set_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.panel_open = open;
        if !open {
            self.end_fill();
            self.tell_read(cx);
        }
        self.show_current_panel(cx);
        self.keep_place(cx);
        cx.notify();
    }

    pub(super) fn remember_panel(&mut self, cx: &App) -> bool {
        let Some(tab) = self.panel.read(cx).selection(cx) else { return false };
        let state = crate::yours::PanelPlace {
            open: self.panel_open,
            width: (self.panel_width != panel::WIDTH).then(|| f32::from(self.panel_width)),
            tab: Some(tab),
        };
        let key = self.panel_key.as_deref().unwrap_or_default();
        if self.panels.get(key) == Some(&state) { return false; }
        self.panels.insert(key.to_owned(), state);
        true
    }

    fn show_current_panel(&mut self, cx: &mut Context<Self>) {
        let saved = self.panels.get(self.panel_key.as_deref().unwrap_or_default());
        let visible = self.workspace_visible(cx) && self.panel_shown();
        self.panel.update(cx, |panel, cx| {
            panel.set_visible(visible, cx);
            if self.panel_open && let Some(tab) = saved.and_then(|saved| saved.tab.as_ref()) {
                panel.restore_selection(tab, cx);
            }
            panel.set_shown(self.panel_open, cx);
        });
    }

    /// Whether the side panel goes beside what's in view: a conversation in Sessions (or the
    /// landing view), or a bot's conversation in Bots.
    pub fn panel_here(&self) -> bool {
        self.area == Area::Sessions && self.sessions_page().is_none() || self.bot_chat().is_some()
    }

    /// Whether the window has another card over it, as it's drawn.
    pub(crate) fn set_noted(&mut self, noted: bool) {
        self.noted = noted;
    }

    /// Whether what's in view has a composer: a conversation, or a group chat in Bots.
    pub(super) fn composer_in_view(&self, cx: &App) -> bool {
        self.panel_here()
            || self.area == Area::Bots
                && self.area_view(Area::Bots).and_then(|view| view.read(cx).selected()).is_some_and(|key| key.starts_with("group_chat:"))
    }

    /// The conversation the side panel goes beside: a bot's in Bots, the open one in Sessions.
    pub(super) fn panel_session(&self) -> Option<&str> {
        match self.bot_chat() {
            Some(_) => self.bot_chat.as_ref().map(|chat| chat.session.as_str()),
            None => self.opened().filter(|_| self.area == Area::Sessions),
        }
    }

    /// Opens the side panel on `kind`, in the conversation in view: its tab, or a new one.
    pub fn show_panel(&mut self, kind: Kind, cx: &mut Context<Self>) {
        // (In the conversation in view's tabs; opened first: what's asked for is what it starts on.)
        self.place_panel(cx);
        self.panel.update(cx, |panel, cx| panel.open(kind, cx));
        if !self.panel_open {
            self.set_panel_open(true, cx);
        }
    }

    /// The Activity column, from the conversation's header button: opened right of the chat (which
    /// narrows to make room) or closed, for the window. Nothing else closes it.
    /// In a window without room for it beside the side panel, opening it closes the panel.
    pub fn toggle_activity(&mut self, cx: &mut Context<Self>) {
        // (Covered by the panel, it's shown again rather than closed unseen.)
        if self.is_panel_filled() {
            self.fill_panel(false, cx);
            if self.activity_open {
                return;
            }
        }
        self.activity_open = !self.activity_open;
        self.show_activity(cx);
        // (Closed, every conversation's card goes: opened again, each starts on its sections.)
        if !self.activity_open {
            self.activity_cards.clear();
        }
        if self.activity.is_some() && self.panel_shown() && !self.layout_widths(self.last_wide, cx).docks {
            self.set_panel_open(false, cx);
        }
        cx.notify();
    }

    /// The conversation in view's Activity, while its column shows.
    pub fn activity(&self) -> Option<&Entity<crate::work_bars::ActivityCard>> {
        self.activity.as_ref().map(|(_, card)| card)
    }

    /// The Activity of the conversation the column goes beside: a bot's in Bots, the open one in
    /// Sessions (none: no conversation, or one not started yet).
    fn activity_bars(&self, cx: &App) -> Option<Entity<crate::work_bars::WorkBars>> {
        (self.panel_here() && !self.client.gate().is_held() && self.sidebar_available() && self.panel_session().is_some())
            .then(|| self.bot_chat().map(|(_, view)| view).or_else(|| self.conversation()))
            .flatten()
            .map(|view| view.read(cx).bars().clone())
    }

    /// The column shows the conversation in view's Activity while it's open: its card, kept or
    /// made as it comes into view, and the one before told it's no longer on screen (it follows
    /// nothing meanwhile).
    pub(super) fn show_activity(&mut self, cx: &mut Context<Self>) {
        let bars = self.activity_open.then(|| self.activity_bars(cx)).flatten();
        let now = bars.as_ref().map(Entity::downgrade);
        if self.activity.as_ref().map(|(was, _)| was) == now.as_ref() {
            return;
        }
        if let Some((_, card)) = self.activity.take() {
            card.update(cx, |card, cx| card.set_shown(false, cx));
        }
        // (A card goes with its conversation's view.)
        self.activity_cards.retain(|(kept, _)| kept.upgrade().is_some());
        let (Some(bars), Some(now)) = (bars, now) else { return };
        let card = match self.activity_cards.iter().find(|(kept, _)| *kept == now) {
            Some((_, card)) => card.clone(),
            None => {
                let card = crate::work_bars::WorkBars::column(&bars, cx);
                self.activity_cards.push((now.clone(), card.clone()));
                card
            }
        };
        card.update(cx, |card, cx| card.set_shown(self.content_visible, cx));
        self.activity = Some((now, card));
    }

    /// Whether a window `wide` is narrow, the Activity column's room taken from it where it shows:
    /// the sidebar folds away before the chat goes under its narrowest.
    pub(super) fn narrow_at(&self, wide: Pixels) -> bool {
        let activity = if self.activity.is_some() { crate::work_bars::COLUMN_NARROWEST } else { px(0.) };
        wide - activity < NARROW
    }

    /// Every width the window's layout is made from, worked out together for a window `wide`.
    pub(super) fn layout_widths(&self, wide: Pixels, cx: &App) -> LayoutWidths {
        let activity_narrow = if self.activity.is_some() { crate::work_bars::COLUMN_NARROWEST } else { px(0.) };
        let shows_sidebar = self.sidebar_available() && self.sidebar_shown();
        let panel_shown = self.panel_shown();
        let docks_sidebar = if shows_sidebar {
            self.sidebar_width_within(wide - panel::NARROWEST - activity_narrow, cx)
        } else {
            px(0.)
        };
        let docks = wide - docks_sidebar - panel::CONVERSATION_NARROWEST - activity_narrow >= panel::NARROWEST;
        let sidebar_viewport = if panel_shown && docks {
            wide - panel::NARROWEST - activity_narrow
        } else {
            wide - activity_narrow
        };
        let sidebar = shows_sidebar.then(|| self.sidebar_width_within(sidebar_viewport, cx));
        let sidebar_width = sidebar.unwrap_or(px(0.));
        let activity = self.activity.is_some().then(|| {
            let panel = if panel_shown && docks { panel::NARROWEST } else { px(0.) };
            let room = wide - sidebar_width - panel::CONVERSATION_NARROWEST - panel;
            room.clamp(crate::work_bars::COLUMN_NARROWEST, crate::work_bars::COLUMN_WIDTH)
        });
        let widest_panel = {
            let room = wide - sidebar_width - panel::CONVERSATION_NARROWEST - activity.unwrap_or(px(0.));
            // Keep the conversation and left sidebar at their minimums. At the smallest
            // window sizes the right panel can render below its usual minimum.
            room.clamp(px(0.), panel::WIDEST)
        };
        LayoutWidths {
            docks,
            sidebar,
            sidebar_viewport,
            activity,
            widest_panel,
            compact: sidebar.is_some_and(sidebar::compact_bots),
        }
    }

    /// Opens the side panel on the browser page a card asks for something on.
    pub(super) fn show_asked_page(&mut self, page: &str, ask: &str, cx: &mut Context<Self>) {
        self.place_panel(cx);
        self.panel.update(cx, |panel, cx| panel.show_asked_page(page, ask, cx));
        if !self.panel_open {
            self.set_panel_open(true, cx);
        }
    }

    /// Opens the side panel on what the conversation sent you to (from its Outputs).
    pub fn arrive(&mut self, arrival: panel::Arrival, cx: &mut Context<Self>) {
        self.place_panel(cx);
        self.panel.update(cx, |panel, cx| panel.arrive(arrival, cx));
        if !self.panel_open {
            self.set_panel_open(true, cx);
        }
    }

    /// Opens `path` in its own tab in the side panel (a file the conversation names or shows).
    pub fn preview_file(&mut self, path: &str, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel_file(path, cx);
    }

    /// Opens `path` from a conversation in the side panel: a local `.html` or `.htm` page in the
    /// conversation computer's Browser tab where it has one, any other file in its file tab.
    pub(super) fn open_panel_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.place_panel(cx);
        self.panel.update(cx, |panel, cx| panel.open_file(path, cx));
        if !self.panel_open {
            self.set_panel_open(true, cx);
        }
    }

    /// The conversation the panel follows, and the folder it shows: the session's in view (its
    /// worktree's, for one in a worktree; a bot's in Bots), or on the landing view the project a
    /// new one starts in.
    pub(super) fn place_panel(&mut self, cx: &mut Context<Self>) {
        let key = self.panel_session().map(str::to_owned);
        let switching = key != self.panel_key;
        if switching {
            self.remember_panel(cx);
            self.panel.update(cx, |panel, cx| panel.set_shown(false, cx));
            self.panel_key = key.clone();
            let saved = self.panels.get(key.as_deref().unwrap_or_default());
            self.panel_open = saved.is_some_and(|state| state.open);
            self.panel_width = saved.and_then(|state| state.width).map(|w| px(w).max(panel::NARROWEST)).unwrap_or(panel::WIDTH);
            self.resizing = None;
            self.end_fill();
        }
        let place = match self.panel_session() {
            Some(session) => self.listing.facts(session).and_then(|facts| {
                // (A chat's own folder, where it isn't its computer's chats folder: this one's, as its box says.)
                let chats = facts.on.is_none().then(|| self.info.as_ref()?.chats.as_deref()).flatten();
                kuvo_box::sessions::panel_folder(facts, chats).map(|directory| Place { directory: directory.to_owned(), session: Some(session.to_owned()) })
            }),
            None => match self.landing_place() {
                StartIn::Project(directory) => Some(Place { directory, session: None }),
                _ => None,
            },
        };
        // (Another computer's session: its files, terminals, browser and Changes are that one's.)
        let view = self.bot_chat().map(|(_, view)| view).or_else(|| self.conversation());
        let elsewhere = view
            .map(|view| view.read(cx).client())
            .filter(|client| !client.same_connection(&self.client))
            .cloned();
        // (Its computer by name, as its composer's chip says it, for a side chat's.)
        let on = view.and_then(|view| view.read(cx).composer().read(cx).session_on_name().map(str::to_owned));
        let on_key = view.and_then(|view| view.read(cx).composer().read(cx).session_on().map(str::to_owned));
        let waking = view.map(|view| view.read(cx).waking().clone());
        let shown = key.as_ref().and_then(|key| self.panel_shown_later.remove(key));
        let bot = self.bot_chat().is_some();
        let shown_opens = shown.is_some();
        self.panel.update(cx, |panel, cx| {
            panel.set_conversation_on(key, place, elsewhere, bot, cx);
            panel.set_computer(on_key, on, cx);
            panel.set_waking(waking, cx);
            match shown {
                Some((_, Some(folder))) => panel.reveal_folder(&folder, cx),
                Some((Kind::File(path), None)) => panel.open_file(&path, cx),
                Some((kind, None)) => panel.open(kind, cx),
                None => {}
            }
        });
        if switching && self.panel_open {
            self.show_current_panel(cx);
        }
        if shown_opens && !self.panel_open {
            self.set_panel_open(true, cx);
        }
    }

    /// A drag of the panel's edge started at `x`.
    pub fn start_resize(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.resizing = Some((x, self.panel_width));
        cx.notify();
    }

    /// The panel's edge dragged to `x` in a window `wide`: wider as it goes left, within its
    /// bounds, never leaving the conversation narrower than its narrowest.
    pub fn resize_to(&mut self, x: Pixels, wide: Pixels, cx: &mut Context<Self>) {
        let Some((from, width)) = self.resizing else { return };
        let widest = self.layout_widths(wide, cx).widest_panel;
        if widest >= panel::NARROWEST {
            self.panel_width = (width + (from - x)).clamp(panel::NARROWEST, widest);
        }
        cx.notify();
    }

    pub fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.resizing.take().is_some() {
            self.keep_place(cx);
            cx.notify();
        }
    }

    /// Its width as it first opened.
    pub fn reset_panel_width(&mut self, cx: &mut Context<Self>) {
        self.panel_width = panel::WIDTH;
        self.keep_place(cx);
        cx.notify();
    }

    /// The side panel over the conversation, in a window too narrow for it beside it: a sheet that
    /// slides in from the right over a dimmed conversation, which closes it when clicked.
    /// `filling`: over all that's beside the sidebar, or on its way there or back.
    pub(super) fn panel_sheet(&self, viewport: Pixels, filling: Option<Filling>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (scrim, sheet_edge) = (cx.theme().colors.scrim, cx.theme().colors.border);
        let width = filling.map_or_else(|| self.sheet_width(viewport), |filling| filling.width);
        let scrimmed = filling.is_none_or(|filling| filling.moves);
        let keys = kuvo_ui::tab_order::layer("panel-sheet-keys", true, window, cx);
        div()
            .absolute()
            .inset_0()
            .when(scrimmed, |d| d.track_focus(&keys))
            .when(scrimmed, |d| d.child(
                div()
                    .id("panel-scrim")
                    .debug_selector(|| "panel-scrim".into())
                    .absolute()
                    .inset_0()
                    .bg(scrim)
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.panel_open {
                            this.toggle_panel(cx);
                        }
                    })),
            ))
            .child(
                div()
                    .id("panel-sheet")
                    .debug_selector(|| "panel-sheet".into())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(width)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .when(scrimmed, |sheet| sheet.border_l_1().border_color(sheet_edge).shadow(theme.elevated_shadow()))
                    .occlude()
                    .child(self.panel.clone())
                    // It slides in, in the app (tests and shots see where it comes to rest).
                    .map(|sheet| if self.live {
                        sheet.with_animation(
                            "panel-sheet-in",
                            gpui::Animation::new(kuvo_ui::motion::MotionDuration::Slow.duration()).with_easing(gpui::ease_out_quint()),
                            move |sheet, progress| sheet.right(-(width * (1. - progress))),
                        ).into_any_element()
                    } else {
                        sheet.into_any_element()
                    }),
            )
            .into_any_element()
    }

    /// As wide as the sheet is in a window `viewport` wide.
    pub(super) fn sheet_width(&self, viewport: Pixels) -> Pixels {
        self.panel_width.min(viewport - px(48.)).max(px(0.))
    }

    /// The side panel, in the raised panel beside the conversation, with its edge to drag.
    pub(super) fn panel_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        // In a window narrower than it was made for, the panel gives way before the conversation
        // does; its width is kept for a wider one.
        let width = self.panel_width.min(self.layout.widest_panel);
        let resizing = self.resizing.is_some();
        div()
            .relative()
            .flex()
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(c.border)
            .child(div().w(width).h_full().flex().flex_col().overflow_hidden().child(self.panel.clone()))
            .child(
                // The edge to drag: wider than it looks, over the line between the two.
                div()
                    .id("panel-edge")
                    .debug_selector(|| "panel-edge".into())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(-5.))
                    .w(px(8.))
                    .flex()
                    .justify_center()
                    .cursor_col_resize()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                        if event.click_count >= 2 {
                            this.reset_panel_width(cx);
                        } else {
                            this.start_resize(event.position.x, cx);
                        }
                    }))
                    .child(div().w(px(2.)).h_full().when(resizing, |d| d.bg(c.accent)).hover(|s| s.bg(c.border_strong))),
            )
            .into_any_element()
    }

    /// The sidebar's width with `room` for it and the conversation.
    fn sidebar_width_within(&self, room: Pixels, cx: &App) -> Pixels {
        let preferred = self.sidebar_drag.as_ref().map_or_else(
            || sidebar::preferred_width(crate::yours::sidebar_width(cx)),
            |drag| drag.width,
        );
        sidebar::visible_width(sidebar::fit_width(preferred, room, self.can_be_narrow()))
    }

    /// Whether the window has its column to show or hide: not while it's still setting up or waiting on
    /// its computer. (One whose Kuvo is too old for this app has an empty list there, and the way to
    /// everything else.)
    pub fn sidebar_available(&self) -> bool {
        !self.awaits_box()
    }

    pub(super) fn panel_shown(&self) -> bool {
        self.panel_here() && self.panel_open && !self.client.gate().is_held()
            && self.sidebar_available()
    }

    /// Whether the column can be dragged down to a strip of faces: Settings' list can't.
    pub(super) fn can_be_narrow(&self) -> bool {
        !self.settings_in_column()
    }

    pub(super) fn end_sidebar_resize(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.sidebar_drag.take() {
            let width = sidebar::visible_width(drag.width);
            if width != drag.initial {
                crate::yours::change(crate::yours::Change::SidebarWidth(f32::from(width)), cx);
            }
            cx.notify();
        }
    }

    pub(super) fn sidebar_handle(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let dragging = self.sidebar_drag.is_some();
        deferred(
            div()
                .id("sidebar-edge")
                .debug_selector(|| "sidebar-edge".into())
                .absolute()
                .right(px(-4.))
                .top_0()
                .bottom_0()
                .w(px(8.))
                .flex()
                .justify_center()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        this.sidebar_drag = None;
                        crate::yours::change(crate::yours::Change::SidebarWidth(sidebar::WIDTH), cx);
                    } else {
                        this.sidebar_drag = Some(SidebarDrag { from: event.position.x, initial: width, width });
                    }
                    cx.notify();
                }))
                .child(div().w(px(2.)).h_full().when(dragging, |d| d.bg(c.accent)).hover(|s| s.bg(c.border_strong))),
        ).into_any_element()
    }
}

/// The widths the window's layout is made from, measured together: whether the side panel docks,
/// the visible sidebar's width, the room its drag fits in, the Activity column's width, the widest
/// the side panel goes and whether the sidebar is compact.
#[derive(Clone, Copy)]
pub(super) struct LayoutWidths {
    pub(super) docks: bool,
    pub(super) sidebar: Option<Pixels>,
    pub(super) sidebar_viewport: Pixels,
    pub(super) activity: Option<Pixels>,
    pub(super) widest_panel: Pixels,
    pub(super) compact: bool,
}

impl Default for LayoutWidths {
    fn default() -> Self {
        Self {
            docks: false,
            sidebar: None,
            sidebar_viewport: px(0.),
            activity: None,
            widest_panel: px(0.),
            compact: false,
        }
    }
}
