//! Drawing the window.

use super::*;

impl Workspace {
    /// The main view's title and what's beside it, as the title bar shows them: a conversation's
    /// title and its project, or the page an area shows.
    pub fn title(&self, cx: &App) -> (Option<SharedString>, Option<SharedString>) {
        if self.area == Area::WhatsNew { return (Some(self.area.name().into()), None); }
        if self.area == Area::Insights {
            let (title, beside) = self.insights.read(cx).title();
            return (Some(title), beside);
        }
        if self.area == Area::Library {
            let (title, beside) = self.library.read(cx).title();
            return (Some(title), beside);
        }
        if self.area == Area::Marketplace {
            let (title, beside) = self.marketplace.read(cx).title();
            return (Some(title), beside);
        }
        // A bot's conversation, titled as Sessions titles one: the bot's name, and beside it what its
        // move is at, else the computer it's on, where you have more than one, or its job.
        if let Some((bot, _)) = self.bot_chat() {
            let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Bot, bot);
            let moving = self.moves.read(cx).row_status_words(&target).map(|words| SharedString::from(words.to_owned()));
            let listed = self.area_view(Area::Bots).and_then(|view| view.read(cx).titled(bot));
            // (Chief's is just its name: what it's for is said on its page.)
            let chief = self.primary_bot(cx).is_some_and(|primary| primary.bot == bot);
            let (name, beside) = listed.map_or_else(|| (Area::Bots.name().to_owned(), None), |listed| {
                let job = Some(listed.job).filter(|job| !chief && !job.trim().is_empty());
                (listed.name, listed.computer.or(job))
            });
            return (Some(name.into()), moving.or(beside.map(SharedString::from)));
        }
        if self.area != Area::Sessions {
            let Some(view) = self.area_view(self.area) else { return (None, None) };
            let title = view.read(cx).title(cx);
            let picked = view.read(cx).selected().unwrap_or_default();
            // (A bot's page: the computer it's on, where you have more than one, as in its conversation.)
            if let Some(bot) = picked.strip_prefix("bot:").or_else(|| picked.strip_prefix("elsewhere:")) {
                return (Some(title), view.read(cx).titled(bot).and_then(|listed| listed.computer).map(SharedString::from));
            }
            // (Its own name says what it makes.)
            if self.area == Area::Bots && picked == "new" {
                return (Some(title), None);
            }
            let area = if picked.starts_with("group_chat:") || picked.starts_with("group:") { "Group Chat" } else { self.area.name() };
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
            None if self.sessions_page().is_some() => (Some(Area::Sessions.name().into()), None),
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
        if self.news_to_tell(window) {
            cx.defer_in(window, |this, window, cx| this.tell_news(window, cx));
        }
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let viewport = window.viewport_size().width;
        self.last_wide = viewport;
        // The Activity column beside the conversation in view, settled before the window's layout.
        self.show_activity(cx);
        // A narrow window folds its sidebar away until it is brought out again.
        let narrow = self.narrow_at(viewport);
        if self.narrow != narrow {
            // (Settings' pages, and the way back from it, are in the column.)
            self.out_for_settings = narrow && self.settings_in_column();
            self.shown_narrow = self.out_for_settings;
        }
        self.narrow = narrow;
        self.layout = self.layout_widths(viewport, cx);
        self.step_fill(window, cx);
        self.update_content_visibility(cx);
        let layout = self.layout;
        let compact = layout.compact;
        self.dismiss_hidden_quick_search(window, cx);
        // The app's first minutes take the whole window until it's there behind them; while the box is
        // first being asked whether they were had, the window waits, empty, rather than show the app
        // and take it away again.
        if let Some(opening) = self.opening().filter(|_| self.is_covered(cx)).cloned() {
            self.page_feeds(cx);
            return div().relative().size_full().child(opening);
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
        let focus_landing = std::mem::take(&mut self.focus_landing);
        if focus_landing {
            window.focus(&self.landing.focus_handle(cx), cx);
        }
        self.open_chief_first(focus_landing, window, cx);

        // Bots' main view on screen or not, whichever way the window got there.
        let groups_on_screen = self.area == Area::Bots && self.bot_chat().is_none() && !self.client.gate().is_held();
        if self.groups_on_screen != groups_on_screen {
            self.groups_on_screen = groups_on_screen;
            if let Some(view) = self.area_view(Area::Bots).cloned() {
                view.update(cx, |view, cx| view.set_on_screen(groups_on_screen, cx));
            }
        }
        self.tell_chat_open(cx);
        // The side panel shows the tabs of the conversation beside it: a bot's in Bots, the open
        // one in Sessions (nothing changes where it's that one's already).
        if self.panel_here() && (self.panel_open || self.panel_key.as_deref() != self.panel_session()) {
            self.place_panel(cx);
        }
        self.page_feeds(cx);
        let in_insights = self.area == Area::Insights;
        let insights = self.insights.clone();
        // The Library only where this computer's Kuvo has one: its place in ⋯, ⌃7 and View ›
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
        if in_library {
            let bots = self.library_bots(cx);
            library.update(cx, |view, cx| view.set_bots(bots, cx));
        }
        if self.area == Area::Queue && let Some(queue) = self.area_view(Area::Queue).and_then(|view| view.read(cx).queue_page()).cloned() {
            let room = viewport - layout.sidebar.unwrap_or(px(0.));
            queue.update(cx, |queue, cx| queue.set_room(room, cx));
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
        } else if self.area == Area::WhatsNew {
            self.help.as_ref().map_or_else(|| div().size_full().into_any_element(), |help| crate::whats_new::page(help, cx))
        } else if in_library {
            library.clone().into_any_element()
        } else if in_market {
            marketplace.clone().into_any_element()
        } else if let Some(page) = self.import_page_shown(cx) {
            page.clone().into_any_element()
        } else { match (&self.open, self.area_view(self.area)) {
            (_, Some(view)) if !sessions => match (self.bot_chat(), view.read(cx).settings(), view.read(cx).main()) {
                (Some((_, chat)), _, _) => self.bot_chat_view(chat, cx),
                (None, Some(settings), _) => settings.clone().into_any_element(),
                (None, None, Some(main)) => main.into_any_element(),
                (None, None, None) => areas::placeholder(self.area, view.read(cx).title(cx)),
            },
            (Open::Conversation { view, .. }, _) => kept_view(view, cx),
            (Open::List(page), _) => {
                let page = page.clone();
                self.draw_sessions_page(&page, window, cx)
            }
            // Last time's conversation, till the list says whether it's there: nothing yet, not
            // the landing view first.
            _ if self.restoring.session.is_some() => div().debug_selector(|| "restoring".into()).size_full().into_any_element(),
            // Chief's, till the box says it's there: as that conversation itself starts out.
            _ if self.awaits_chief() => div().debug_selector(|| "awaiting-chief".into()).size_full().flex().flex_col()
                .child(kuvo_ui::LoadingLabel::new("loading", "Loading the conversation…").fill()).into_any_element(),
            _ => landing::render(self, window, cx),
        } };
        let sessions_visible = layout.sidebar.is_some() && !compact && !self.settings_in_column() && !self.client.gate().is_held();
        let opened_area = crate::usage_note::opened_area(self.area, self.is_landing(), in_library, in_market);
        crate::usage_note::workspace_frame(sessions_visible, matches!(self.lists, Lists::Ready), opened_area, cx);
        // (The column comes in from its side as the app closes around Chief: the page has its place
        // from the start.)
        let closed = self.opening().map_or(1., |opening| opening.read(cx).closed());
        let slides = layout.sidebar.filter(|_| closed < 1.).map(|width| width * (closed - 1.));
        let bar = title_bar::render(self, layout.sidebar, compact, slides, window, cx);
        let column = layout.sidebar.map(|width| self.draw_column(width, window, cx)).map(|column| match slides {
            Some(by) => div().relative().left(by).h_full().flex_none().child(column).into_any_element(),
            None => column,
        });
        // (What was just done to a row is said over the page where the column has no room for it.)
        let toast = (compact || column.is_none() || self.settings_in_column()).then(|| sidebar::action_error(self, true, cx).or_else(|| self.column_toast(cx).map(IntoElement::into_any_element))).flatten();
        let back = (!self.noted).then(|| crate::restart::card(self.composer_in_view(cx), cx)).flatten();
        let heard = (!self.noted && back.is_none()).then(|| self.heard_card(cx)).flatten();
        let docks = layout.docks;
        let activity = self.activity.as_ref().zip(layout.activity).map(|((_, card), width)| crate::work_bars::column(card, width));
        let filling = self.filling(cx);
        let (filled, behind) = (self.is_panel_filled(), self.said_behind());
        self.panel.update(cx, |panel, cx| panel.set_filled(filled, behind, filling.map(|filling| filling.room), cx));
        // Filled, what it covers isn't drawn: neither the keyboard nor the pointer goes there.
        let covers = filling.is_some_and(|filling| !filling.moves);
        let panel = (self.panel_shown() && docks).then(|| match filling {
            None => self.panel_card(cx),
            // (The conversation keeps its width while the panel's edge moves over it.)
            Some(filling) => {
                let place = filling.moves.then(|| div().flex_none().h_full().w(self.panel_width.min(layout.widest_panel) + px(1.)));
                div().flex_none().h_full().when(covers, |d| d.absolute().inset_0()).children(place).child(self.filled_panel(filling, cx)).into_any_element()
            }
        });
        let sheet = (self.panel_shown() && !docks).then(|| self.panel_sheet(viewport, filling, window, cx));
        // (Beside the app, not in it: none of its keys act on what the plans cover, and Tab stays in
        // them. As the app closes around Chief it has its keys already.)
        let opening = self.opening().cloned().map(|opening| {
            let covers = opening.read(cx).is_over_app().then(|| kuvo_ui::tab_order::layer("plans-over-app", true, window, cx));
            div().absolute().inset_0().when_some(covers, |d, covers| d.track_focus(&covers)).child(opening)
        });
        let app = div()
            .relative()
            .key_context("Workspace")
            .track_focus(&self.focus)
            // (Where nothing else takes it, Tab goes on to what's next.)
            .on_key_down(|event, window, cx| {
                kuvo_ui::tab_order::moves_focus(event, window, cx);
            })
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_session(None, window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.add_project(window, cx)))
            .on_action(cx.listener(|this, _: &crate::new_menu::NewBot, window, cx| this.open_in_bots("new", window, cx)))
            .on_action(cx.listener(|this, _: &crate::new_menu::NewGroupChat, window, cx| this.open_in_bots(crate::group_chats::NEW, window, cx)))
            .on_action(cx.listener(|this, _: &crate::new_menu::BringBotsOver, _, cx| this.import_bots(None, None, cx)))
            .on_action(cx.listener(|this, pin: &crate::area::OpenPin, window, cx| this.open_pin(pin.0, window, cx)))
            // Escape lets go of what's dragged.
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.news.touched()))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.news.touched();
                if event.keystroke.key == "escape" && cx.stop_active_drag(window) {
                    window.refresh();
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &search::OpenSearch, window, cx| {
                this.open_quick_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameSession, window, cx| this.run_shortcut("rename", window, cx)))
            .on_action(cx.listener(|this, _: &ArchiveSession, window, cx| this.run_shortcut("archive", window, cx)))
            .on_action(cx.listener(|this, _: &DeleteSession, window, cx| this.run_shortcut("delete", window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)))
            .on_action(cx.listener(|this, _: &TogglePanel, window, cx| {
                if !this.panel_here() {
                    this.show_area(Area::Sessions, window, cx);
                }
                this.toggle_panel(cx);
            }))
            .on_action(cx.listener(|this, _: &FillPanel, window, cx| {
                if !this.panel_here() {
                    this.show_area(Area::Sessions, window, cx);
                }
                this.toggle_panel_fill(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowChanges, window, cx| {
                if !this.panel_here() {
                    this.show_area(Area::Sessions, window, cx);
                }
                this.show_panel(Kind::Changes, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                if !this.panel_here() {
                    this.show_area(Area::Sessions, window, cx);
                }
                this.show_panel(Kind::Files, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowSessions, window, cx| this.show_area(Area::Sessions, window, cx)))
            .on_action(cx.listener(|this, _: &ShowBots, window, cx| this.show_bots(window, cx)))
            .on_action(cx.listener(|this, _: &ShowChief, window, cx| this.show_chief(window, cx)))
            .on_action(cx.listener(|this, _: &ShowQueue, window, cx| this.open_by_name(Area::Queue, window, cx)))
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
            .on_action(cx.listener(|this, _: &ShowUsage, window, cx| this.open_by_name(Area::Insights, window, cx)))
            .when(library_here, |d| d.on_action(cx.listener(|this, _: &ShowLibrary, window, cx| this.open_by_name(Area::Library, window, cx))))
            .when(market_here, |d| d.on_action(cx.listener(|this, _: &ShowMarketplace, window, cx| this.open_by_name(Area::Marketplace, window, cx))))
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
                            let bots = this.can_be_narrow();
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
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .bg(c.surface)
                    .overflow_hidden()
                    .relative()
                    .children(column)
                    .map(|row| {
                        let place = || div().debug_selector(|| "workspace-content".into()).relative().flex_1().min_w_0().h_full();
                        if covers {
                            return row.child(place().children(panel).children(sheet).children(back).children(heard).children(toast));
                        }
                        row.child(place().child(content).children(back).children(heard).children(toast)).children(activity).children(panel).children(sheet)
                    }),
            )
            .children(self.render_quick_search(window, cx))
            .children(self.create_project.as_ref().map(|(sheet, _)| sheet.clone()))
            .children(self.add_key.as_ref().map(|(sheet, _)| sheet.clone()))
            .children(self.render_remove_project(cx))
            .child(self.moves.clone())
            .child(self.image_viewer.clone())
            .children(self.shortcuts().cloned())
            .children(self.feedback.clone());
        div().relative().size_full().child(app).children(opening)
    }
}

/// A conversation as it was last drawn while nothing in it changed: a bot's face moving in the column
/// beside it, or a line typed in the search over it, doesn't lay it out again. Nor does the line of
/// what its agent does, which moves over it.
pub(super) fn kept_view(view: &Entity<ConversationView>, cx: &App) -> AnyElement {
    let kept = gpui::AnyView::from(view.clone()).cached(gpui::StyleRefinement::default().size_full());
    view.read(cx).line_stage().over(kept).into_any_element()
}
