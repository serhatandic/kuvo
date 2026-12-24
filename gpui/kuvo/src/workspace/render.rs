//! Drawing the window.

use super::*;

impl Workspace {
    /// The main view's title and what's beside it, as the title bar shows them: a conversation's
    /// title and its project, or the page an area shows.
    pub fn title(&self, cx: &App) -> (Option<SharedString>, Option<SharedString>) {
        if self.area == Area::Insights { return (Some(self.area.name().into()), None); }
        if self.area == Area::Library {
            let (title, beside) = self.library.read(cx).title();
            return (Some(title), beside);
        }
        if self.area == Area::Marketplace {
            let (title, beside) = self.marketplace.read(cx).title();
            return (Some(title), beside);
        }
        // A bot's conversation, titled as Sessions titles one: the bot's name, and beside it what
        // its move is at, or its job.
        if let Some((bot, _)) = self.bot_chat() {
            let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Bot, bot);
            let moving = self.moves.read(cx).row_status_words(&target).map(|words| SharedString::from(words.to_owned()));
            let listed = self.area_view(Area::Bots).and_then(|view| match view.read(cx).bots() {
                // (Here, or on another of your computers.)
                Reading::Ready(bots) => bots.bots.iter().find(|each| each.id == bot).map(|bot| (bot.name.clone(), bot.job.clone()))
                    .or_else(|| bots.there().into_iter().find(|there| there.id == bot).map(|there| (there.name, there.job))),
                _ => None,
            });
            let (name, job) = listed.unzip();
            // (Chief's is just its name: what it's for is said on its page.)
            let chief = self.primary_bot(cx).is_some_and(|primary| primary.bot == bot);
            let job = job.filter(|job| !chief && !job.trim().is_empty()).map(SharedString::from);
            return (Some(name.map_or_else(|| SharedString::from(Area::Bots.name()), SharedString::from)), moving.or(job));
        }
        if self.area != Area::Sessions {
            let Some(view) = self.area_view(self.area) else { return (None, None) };
            let title = view.read(cx).title(cx);
            let area = if view.read(cx).selected().is_some_and(|key| key.starts_with("group_chat:") || key.starts_with("group:")) { "Group Chat" } else { self.area.name() };
            let beside = (title.as_ref() != area).then(|| SharedString::from(area));
            return (Some(title), beside);
        }
        match self.opened() {
            Some(session) => {
                let facts = self.listing.facts(session);
                let begun = || self.begun.get(session).map_or(kuvo_box::sessions::UNTITLED, String::as_str);
                let title = facts.map_or_else(begun, |facts| facts.shown_title()).to_owned();
                // (One started here, before the list has it: the project its box said.)
                let project = facts.and_then(|facts| facts.project.clone()).or_else(|| self.started.get(session).cloned().flatten()).map(|project| self.project_name(&project));
                (Some(title.into()), project.map(SharedString::from))
            }
            None => (None, None),
        }
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_updates(cx);
        if self.area != Area::Settings
            && let Some(settings) = self.area_view(Area::Settings).and_then(|view| view.read(cx).settings()).cloned()
        {
            settings.update(cx, |settings, _| settings.hidden());
        }
        // What's New, over the window once the first run is behind you; it takes the keyboard as
        // it comes up, so Esc puts it away.
        let whats_new = match &self.help {
            Some(help) if self.whats_new && matches!(self.welcome, Welcome::Had) => {
                if std::mem::take(&mut self.focus_whats_new) {
                    window.focus(&self.whats_new_focus, cx);
                }
                Some(crate::help::whats_new(help, &self.whats_new_focus, cx))
            }
            _ => None,
        };
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let viewport = window.viewport_size().width;
        self.last_wide = viewport;
        // The Activity column beside the conversation in view, settled before the window's layout.
        self.show_activity(cx);
        // A narrow window folds its sidebar away until it is brought out again.
        let narrow = self.narrow_at(viewport);
        if self.narrow != narrow {
            self.shown_narrow = false;
        }
        self.narrow = narrow;
        self.layout = self.layout_widths(viewport, cx);
        let layout = self.layout;
        let compact = layout.compact;
        self.dismiss_hidden_quick_search(window, cx);
        // The first run takes the whole window until it's done; while the box is first being
        // asked whether it's been had, the window waits, empty, rather than show the app and
        // take it away again.
        if let Some(run) = self.first_run() {
            return div().relative().size_full().child(run.clone());
        }
        if self.awaits_box() {
            // How the box stands, in the window's middle: being reached, or why it can't be.
            let why = match (&self.box_state, &self.welcome_why) {
                (BoxState::Unreachable(why), _) => Some(why.clone()),
                (_, why) => why.clone(),
            };
            // (One that can't be reached says so, with Try Again and another computer to switch to.)
            let blocked = self.blocked(cx);
            let words: AnyElement = match (blocked, why) {
                (Some(blocked), _) => crate::blocked::render(&blocked, cx),
                (None, Some(why)) => div().debug_selector(|| "window-waiting-why".into()).max_w(px(420.)).text_color(c.text_muted).child(why.clone()).into_any_element(),
                _ => kuvo_ui::small::LoadingLabel::new("window-starting", "Starting…").into_any_element(),
            };
            return div()
                .debug_selector(|| "window-waiting".into())
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .flex_col()
                .bg(c.background)
                .text_ui(TypeSize::Small)
                .child(crate::chrome::plain_bar("window-waiting-title-bar", title_bar::HEIGHT))
                .child(div().flex_1().flex().items_center().justify_center().pb(px(96.)).child(words));
        }
        if std::mem::take(&mut self.focus_landing) {
            window.focus(&self.landing.focus_handle(cx), cx);
        }
        // The first run done: you land in Chief's conversation, once the box names it (a box from
        // before names none: its landing view stays), unless you've gone elsewhere meanwhile.
        if self.chief_after_first_run {
            if self.area != Area::Sessions || !matches!(self.open, Open::Landing) || self.open_chief(window, cx) || self.bots_read(cx) {
                self.chief_after_first_run = false;
            }
        }

        // Bots' main view on screen or not, whichever way the window got there.
        let groups_on_screen = self.area == Area::Bots && self.bot_chat().is_none() && !self.client.gate().is_held();
        if self.groups_on_screen != groups_on_screen {
            self.groups_on_screen = groups_on_screen;
            if let Some(view) = self.area_view(Area::Bots).cloned() {
                view.update(cx, |view, cx| view.set_on_screen(groups_on_screen, cx));
            }
        }
        let import_on_screen = self.import_page_shown(cx).is_some() && !self.client.gate().is_held();
        if self.import_on_screen != import_on_screen {
            self.import_on_screen = import_on_screen;
            if let Some((page, ..)) = &self.bot_import {
                page.update(cx, |page, cx| {
                    if import_on_screen {
                        page.shown(cx);
                    } else {
                        page.hidden();
                    }
                });
            }
        }
        // The bot whose conversation shows: what it finished or stopped on is seen (the box's).
        let chat_open = self.bot_chat().map(|(bot, _)| bot.to_owned());
        if self.chat_open != chat_open {
            self.chat_open = chat_open.clone();
            if let Some(view) = self.area_view(Area::Bots).cloned() {
                view.update(cx, |view, cx| view.set_chat_open(chat_open, cx));
            }
        }
        // The side panel shows the tabs of the conversation beside it: a bot's in Bots, the open
        // one in Sessions (nothing changes where it's that one's already).
        if self.panel_here(cx) && (self.panel_open || self.panel_key.as_deref() != self.panel_group(cx).or_else(|| self.panel_session())) {
            self.place_panel(cx);
        }
        let in_insights = self.area == Area::Insights;
        let show_insights = in_insights && self.client.drawn_gate().has("usage.insights");
        let insights = self.insights.clone();
        insights.update(cx, |view, cx| view.shown(show_insights, cx));
        // The Library only where this computer's Kuvo has one: its rail button, ⌃7 and View ›
        // Library are hidden elsewhere, and a window left on it goes back to Sessions.
        let library_here = self.client.drawn_gate().has("library");
        if window.is_window_active() {
            crate::app_menu::show_library(library_here, cx);
        }
        if self.area == Area::Library && !library_here && self.client.gate() != kuvo_box::Gate::Unknown {
            cx.defer_in(window, |this, window, cx| {
                if this.area == Area::Library && !this.client.gate().has("library") {
                    this.show_area(Area::Sessions, window, cx);
                }
            });
        }
        // The Marketplace, likewise, only where the box serves it.
        let market_here = self.client.drawn_gate().has("marketplace");
        if self.area == Area::Marketplace && !market_here && self.client.gate() != kuvo_box::Gate::Unknown {
            cx.defer_in(window, |this, window, cx| {
                if this.area == Area::Marketplace && !this.client.gate().has("marketplace") {
                    this.show_area(Area::Sessions, window, cx);
                }
            });
        }
        let in_market = self.area == Area::Marketplace && market_here;
        let marketplace = self.marketplace.clone();
        marketplace.update(cx, |view, cx| view.shown(in_market, cx));
        let in_library = self.area == Area::Library && library_here;
        let library = self.library.clone();
        let show_library = in_library;
        library.update(cx, |view, cx| view.shown(show_library, cx));
        if in_library {
            let bots = self.library_bots(cx);
            library.update(cx, |view, cx| view.set_bots(bots, cx));
        }
        let sessions = self.area == Area::Sessions;
        // A computer whose Kuvo this app can't read (older, held) is each area's title and one
        // quiet line, with what moves it on, in every area but Settings: never a page of its own,
        // never one opened empty. One that can't be reached keeps the rows it last had.
        let blocked = (self.area != Area::Settings).then(|| self.blocked(cx)).flatten().filter(|blocked| blocked.kind == "held");
        let content: AnyElement = if let Some(blocked) = &blocked {
            let title = match self.area_view(self.area) {
                Some(view) if self.area != Area::Sessions => view.read(cx).title(cx),
                _ => self.area.name().into(),
            };
            div().debug_selector(|| "held-area".into()).size_full().child(crate::blocked::quiet(blocked, title, cx)).into_any_element()
        } else if in_insights {
            insights.into_any_element()
        } else if in_library {
            library.clone().into_any_element()
        } else if in_market {
            marketplace.clone().into_any_element()
        } else if let Some(page) = self.import_page_shown(cx) {
            page.clone().into_any_element()
        } else { match (&self.open, self.area_view(self.area)) {
            (_, Some(view)) if !sessions => match (self.bot_chat(), view.read(cx).settings(), view.read(cx).main()) {
                (Some((_, chat)), _, _) => self.bot_chat_view(chat),
                (None, Some(settings), _) => settings.clone().into_any_element(),
                (None, None, Some(main)) => main.into_any_element(),
                (None, None, None) => areas::placeholder(self.area, view.read(cx).title(cx)),
            },
            (Open::Conversation { view, .. }, _) => view.clone().into_any_element(),
            // Last time's conversation, till the list says whether it's there: nothing yet, not
            // the landing view first.
            _ if self.restoring.session.is_some() => div().debug_selector(|| "restoring".into()).size_full().into_any_element(),
            _ => landing::render(self, window, cx),
        } };
        let width = layout.sidebar;
        let sidebar_area = if compact && !in_library { Area::Bots } else { self.area };
        let area_view = self.area_view(sidebar_area).cloned();
        if let Some(view) = &area_view {
            let mode = match (compact, sessions) {
                (false, _) => areas::SidebarMode::Full,
                (true, false) => areas::SidebarMode::Avatars,
                (true, true) => areas::SidebarMode::SessionAvatars(
                    self.opened().and_then(|id| self.listing.facts(id)).and_then(|facts| facts.bot.clone()),
                ),
            };
            view.update(cx, |view, cx| view.set_sidebar_mode(mode, cx));
        }
        // The offer of a computer from Kuvo at the sidebar's foot, while nothing's rented and until
        // it's closed: not in Settings, which lists your computers and plans already.
        let closed = crate::yours::now(cx).offer_closed;
        let offer = (!compact && sidebar_area != Area::Settings && !in_library && crate::plans::promo::foot_offered(self.account.read(cx), &self.computers, closed))
            .then(|| self.account.read(cx).from_price())
            .flatten()
            .map(|from| {
                let (plans, close) = (cx.entity().downgrade(), cx.entity().downgrade());
                crate::plans::promo::foot_card(
                    &from,
                    move |_, window, cx| {
                        plans.update(cx, |workspace, cx| workspace.show_in_computers("plans", window, cx)).ok();
                    },
                    move |_, _, cx| {
                        crate::yours::change(crate::yours::Change::OfferClosed, cx);
                        close.update(cx, |_, cx| cx.notify()).ok();
                    },
                    cx,
                )
            });
        let sessions_visible = sessions && width.is_some() && area_view.is_none() && !self.client.gate().is_held();
        let opened_area = crate::usage_note::opened_area(self.area, self.is_landing(), in_library, in_market);
        crate::usage_note::workspace_frame(sessions_visible, matches!(self.lists, Lists::Ready), opened_area, cx);
        let sidebar = width.map(|width| {
            let content = match area_view {
                _ if in_library => library.update(cx, |view, cx| view.sidebar(cx)),
                Some(view) => view.into_any_element(),
                None => sidebar::render(self, window, cx),
            };
            div()
                .id("area-sidebar")
                .debug_selector(|| "area-sidebar".into())
                .relative()
                .w(width)
                .h_full()
                .flex_none()
                .bg(c.sidebar)
                .border_r_1()
                .border_color(c.border)
                .flex()
                .flex_col()
                .child(div().flex_1().min_h_0().w_full().child(content))
                .children(offer)
                .child(self.sidebar_handle(width, cx))
        });
        let back = crate::restart::went_back(cx).filter(|_| !self.noted).map(|(version, words)| crate::restart::back_card(words, version, self.bar_over_conversation(cx), cx));
        let docks = layout.docks;
        let activity = self.activity.as_ref().zip(layout.activity).map(|((_, card), width)| crate::work_bars::column(card, width));
        let panel = (self.panel_shown(cx) && docks).then(|| self.panel_card(cx));
        let sheet = (self.panel_shown(cx) && !docks).then(|| self.panel_sheet(viewport, cx));
        div()
            .relative()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_session(None, window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.add_project(window, cx)))
            .on_action(cx.listener(|this, _: &crate::new_menu::NewBot, window, cx| this.open_in_bots("new", window, cx)))
            .on_action(cx.listener(|this, _: &crate::new_menu::NewGroupChat, window, cx| this.open_in_bots(crate::group_chats::NEW, window, cx)))
            .on_action(cx.listener(|this, _: &crate::new_menu::BringBotsOver, _, cx| this.import_bots(None, None, cx)))
            .on_action(cx.listener(|this, pin: &crate::area::OpenPin, window, cx| this.open_pin(pin.0, window, cx)))
            // Escape lets go of what's dragged.
            .capture_key_down(|event, window, cx| {
                if event.keystroke.key == "escape" && cx.stop_active_drag(window) {
                    window.refresh();
                    cx.stop_propagation();
                }
            })
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| this.focus_search(window, cx)))
            .on_action(cx.listener(|this, _: &search::OpenSearch, window, cx| {
                this.open_quick_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameSession, window, cx| this.run_shortcut("rename", window, cx)))
            .on_action(cx.listener(|this, _: &ArchiveSession, window, cx| this.run_shortcut("archive", window, cx)))
            .on_action(cx.listener(|this, _: &DeleteSession, window, cx| this.run_shortcut("delete", window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)))
            .on_action(cx.listener(|this, _: &TogglePanel, window, cx| {
                if !this.panel_here(cx) {
                    this.show_area(Area::Sessions, window, cx);
                }
                this.toggle_panel(cx);
            }))
            .on_action(cx.listener(|this, _: &ShowChanges, window, cx| {
                if !this.panel_here(cx) {
                    this.show_area(Area::Sessions, window, cx);
                }
                this.show_panel(Kind::Changes, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                if !this.panel_here(cx) {
                    this.show_area(Area::Sessions, window, cx);
                }
                this.show_panel(Kind::Files, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowSessions, window, cx| this.show_area(Area::Sessions, window, cx)))
            .on_action(cx.listener(|this, _: &ShowBots, window, cx| this.show_bots(window, cx)))
            .on_action(cx.listener(|this, _: &ShowChief, window, cx| this.show_chief(window, cx)))
            .on_action(cx.listener(|this, _: &ShowQueue, window, cx| this.show_area(Area::Queue, window, cx)))
            .on_action(cx.listener(|this, _: &ShowComputers, window, cx| this.show_in_computers("this", window, cx)))
            .when(!matches!(crate::chrome::Frame::current(window, cx), crate::chrome::Frame::Mac), |d| {
                d.on_action(cx.listener(|this, _: &crate::CheckForUpdates, window, cx| {
                    // The installed updater reports progress on this page.
                    if let Some(updates) = crate::updates::Updates::get(cx) {
                        updates.update(cx, |updates, cx| updates.check(cx));
                        this.show_setting("yours/updates", window, cx);
                    }
                }))
            })
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.open_settings(window, cx)))
            .on_action(cx.listener(|this, _: &ShowUsage, window, cx| this.show_area(Area::Insights, window, cx)))
            .when(library_here, |d| d.on_action(cx.listener(|this, _: &ShowLibrary, window, cx| this.show_area(Area::Library, window, cx))))
            .when(market_here, |d| d.on_action(cx.listener(|this, _: &ShowMarketplace, window, cx| this.press_marketplace(window, cx))))
            .on_action(cx.listener(|this, place: &OpenPlace, window, cx| {
                if let Some(place) = crate::proposal::opens(&place.what) { this.open_place(&place, None, window, cx); }
            }))
            .on_action(cx.listener(|this, filter: &UsageFilter, window, cx| this.open_insights(Some(filter.clone()), window, cx)))
            .on_action(cx.listener(|this, _: &ShowAccounts, window, cx| this.show_setting(crate::settings::ACCOUNTS, window, cx)))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.go_back(window, cx)))
            .on_action(cx.listener(|this, _: &Forward, window, cx| this.go_forward(window, cx)))
            .on_action(cx.listener(|this, _: &OpenHelp, _, cx| {
                let docs = this.help.as_ref().map_or(crate::area::HELP, |help| help.links.docs.as_str());
                kuvo_ui::links::open(docs, kuvo_ui::links::Place::HelpMenu, cx);
            }))
            // A drag of the panel's edge, wherever the pointer goes meanwhile.
            .when(self.resizing.is_some(), |d| {
                d.cursor_col_resize()
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        // Let go outside the window: the drag ends as the pointer comes back.
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.end_resize(cx);
                        } else {
                            this.resize_to(event.position.x, window.viewport_size().width, cx);
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_resize(cx)))
            })
            .when(self.sidebar_drag.is_some(), |d| {
                d.cursor_col_resize()
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.end_sidebar_resize(cx);
                        } else {
                            let bots = this.can_show_bot_strip();
                            let viewport = this.layout_widths(window.viewport_size().width, cx).sidebar_viewport;
                            let Some(drag) = &mut this.sidebar_drag else { return };
                            let width = drag.initial + event.position.x - drag.from;
                            drag.width = sidebar::fit_width(width, viewport, bots);
                            cx.notify();
                        }
                    }))
                    .capture_any_mouse_up(cx.listener(|this, event: &MouseUpEvent, _, cx| {
                        if event.button == MouseButton::Left {
                            this.end_sidebar_resize(cx);
                        }
                    }))
            })
            .on_action(cx.listener(|_, _: &ToggleAppearance, _, cx| {
                // (From what's shown, not a theme being tried.)
                let next = kuvo_ui::Theme::shown(cx).toggled();
                crate::yours::set_theme(next, cx);
            }))
            // Escape closes the title bar's card that's open (it never holds the keyboard), before
            // the field that does (the composer's Escape would stop a run) hears it.
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.close_title_card(cx) {
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .relative()
            .size_full()
            .bg(c.background)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(title_bar::render(self, width.map(|width| rail::WIDTH + CARD_EDGE + width), compact, window, cx))
            .child(
                div().flex_1().min_h_0().flex().child(rail::render(self, cx)).child(
                    // The area's sidebar and its main view share one raised panel, its corner
                    // rounded against the rail.
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .bg(c.surface)
                        .rounded_tl(radius::CARD)
                        .border_t_1()
                        .border_l_1()
                        .border_color(c.border)
                        .overflow_hidden()
                        .relative()
                        .children(sidebar)
                        .child(div().debug_selector(|| "workspace-content".into()).relative().flex_1().min_w_0().h_full().child(content).children(back))
                        .children(activity)
                        .children(panel)
                        .children(sheet)
                        .child(card_corner(c.background)),
                ),
            )
            .children(self.render_quick_search(window, cx))
            .children(self.create_project.as_ref().map(|(sheet, _)| sheet.clone()))
            .children(self.add_key.as_ref().map(|(sheet, _)| sheet.clone()))
            .children(self.render_remove_project(cx))
            .child(self.moves.clone())
            .child(self.image_viewer.clone())
            .children(self.shortcuts().cloned())
            .children(whats_new)
            .children(self.feedback.clone())
    }
}
