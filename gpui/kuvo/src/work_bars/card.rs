use super::*;

#[cfg(feature = "stand-in")]
impl ActivityCard {
    /// Customize showing in it.
    pub fn customize(&mut self, cx: &mut Context<Self>) {
        self.customizing = true;
        cx.notify();
    }

    /// `session`'s row drawn as if pointed at, its stop shown.
    pub fn point_at_session(&mut self, session: &str, cx: &mut Context<Self>) {
        self.pointed = Some(session.to_owned());
        cx.notify();
    }

    /// Held loading, as it shows until every section has been read.
    pub fn hold_loading(&mut self, cx: &mut Context<Self>) {
        self.held_loading = true;
        cx.notify();
    }

    /// Edit the number in place for the Activity screenshot.
    pub fn edit_summary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activity.update(cx, |bars, cx| bars.edit_summary(window, cx)).ok();
    }

    /// All of its sessions at work, or its commands, in a list of their own.
    pub fn list_all(&mut self, processes: bool, cx: &mut Context<Self>) {
        self.drilldown = Some(Drilldown::All(if processes { Listed::Processes } else { Listed::Sessions }));
        cx.notify();
    }

    /// Its outputs of one kind, all of them.
    pub fn show_outputs(&mut self, kind: OutputKind, window: &mut Window, cx: &mut Context<Self>) {
        let (client, live) = (self.client.clone(), self.live);
        self.show_outputs_kind_with(kind, client, live, window, cx);
    }
}

/// The most pictures Outputs' row holds: as many [`TILE`]s, [`space::S1_5`] apart, as fit the
/// widest card ([`COLUMN_WIDTH`] less its padding: 286 px) …
const STRIP_IMAGES: usize = 4;
/// … and as fit the smallest ([`COLUMN_SMALLEST`]: 194 px).
const STRIP_FITS_NARROWEST: usize = 2;
/// The most pictures the Pictures section shows before how many more.
const PICTURES_SHOWN: usize = 8;
/// A picture's or an image output's small tile, as D1 draws them.
const TILE: (f32, f32) = (64., 44.);
/// The most subagent marks in the Subagents row, each once.
const SUBAGENT_MARKS: usize = 4;
const GRID_THUMB_LIMIT: usize = 24;
const RECENT_FILES: usize = 3;
/// The most rows a section shows before "Show all" (Sessions, Side chats, Processes).
const INLINE_ROWS: usize = 5;
/// A row's height in the card and in its lists.
const ROW_HEIGHT: Pixels = px(30.);
const FINISHED_PAGE_SIZE: usize = 20;

/// A conversation's Activity, drawn in its column beside the conversation.
pub struct ActivityCard {
    /// Its conversation's box, the conversation, and whether it follows the box (else it reads
    /// at once: tests and shots).
    client: BoxClient,
    session: String,
    live: bool,
    activity: WeakEntity<WorkBars>,
    focus: FocusHandle,
    drilldown: Option<Drilldown>,
    finished_filter: FinishedFilter,
    finished_limit: usize,
    finished_search: Entity<TextField>,
    _finished_search_sub: Subscription,
    outputs: Option<Outputs>,
    output_pictures: Option<Outputs>,
    outputs_failed: bool,
    thumbnails: HashMap<String, (Version, Option<std::sync::Arc<gpui::Image>>)>,
    thumb_requests: Vec<(String, Version)>,
    /// How wide the Outputs row of pictures was drawn, as many tiles as it holds say how many more
    /// there are (drawn again once it's measured).
    strip_width: std::rc::Rc<std::cell::Cell<Pixels>>,
    /// How wide the card was drawn, as its headings' words fit it.
    card_width: std::rc::Rc<std::cell::Cell<Pixels>>,
    reading_thumbs: Vec<Task<()>>,
    preview: Option<(String, Preview)>,
    reading: Option<Task<()>>,
    more: Option<Task<()>>,
    loaded_pages: usize,
    picture_pages: usize,
    picture_more: Option<Task<()>>,
    wake_schedule: Option<Entity<WakeSchedule>>,
    /// Draws again as its schedule is read (it waits for it before drawing).
    _wake_read: Option<Subscription>,
    /// Where its wake-ups and watches are read: the conversation's.
    wake_source: wakes::Source,
    _activity_subscription: Subscription,
    _outputs: Option<(Follow<Followed<Outputs>>, Task<()>)>,
    _output_pictures: Option<(Follow<Followed<Outputs>>, Task<()>)>,
    /// The conversation's side chats, followed while the popover's open.
    side: Option<kuvo_box::side_chats::SideChats>,
    /// Its side chats were read, or couldn't be, or its box keeps none.
    side_heard: bool,
    _side: Option<(Follow<Followed<kuvo_box::side_chats::SideChats>>, Task<()>)>,
    /// Its subagents at work and done, once read.
    subagents: Option<kuvo_box::subagents::Subagents>,
    subagents_heard: bool,
    _subagents: Option<(Follow<Followed<kuvo_box::subagents::Subagents>>, Task<()>)>,
    /// Which sections it shows, as this computer's box keeps them.
    sections: Entity<Sections>,
    _sections: Subscription,
    /// Customize shows in its place: a switch a section.
    customizing: bool,
    /// Its tab isn't on screen: it follows nothing meanwhile.
    paused: bool,
    _conversation: Option<Subscription>,
    /// Held loading, to show how it looks (shots).
    #[cfg(feature = "stand-in")]
    held_loading: bool,
    /// The session row the pointer is on: only it has its stop, so no hidden stop takes focus.
    pointed: Option<String>,
}

impl Focusable for ActivityCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ActivityCard {
    pub(super) fn new(activity: &Entity<WorkBars>, cx: &mut Context<Self>) -> Self {
        let bars = activity.read(cx);
        let (source, nearest) = (bars.wake_source(), bars.nearest.clone());
        Self::with_source(activity, source, nearest, cx)
    }

    /// Follows what each section shown needs, and stops following what a hidden one did: a
    /// hidden section starts nothing, and showing it starts it (live; else it's read at once).
    fn follow_shown(&mut self, cx: &mut Context<Self>) {
        if self.paused {
            return;
        }
        let (client, session, live) = (self.client.clone(), self.session.clone(), self.live);
        // What it made.
        if !self.shows(Section::Outputs, cx) {
            self._outputs = None;
            self._output_pictures = None;
        } else if live && self._outputs.is_none() {
            let follow = client.follow_session_outputs(&session);
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    if this.update(cx, |this, cx| this.take_outputs(update, cx)).is_err() {
                        break;
                    }
                }
            });
            self._outputs = Some((follow, task));
            if let Some(follow) = client.follow_session_output_pictures(&session) {
                let updates = follow.updates().clone();
                let fetch_client = client.clone();
                let task = cx.spawn(async move |this, cx| {
                    while let Ok(update) = updates.recv().await {
                        if this.update(cx, |this, cx| {
                            if let Followed::Now(page) = update {
                                this.take_output_pictures(page, fetch_client.clone(), cx);
                            }
                        }).is_err() { break; }
                    }
                });
                self._output_pictures = Some((follow, task));
            } else {
                self.output_pictures = None;
                self.picture_pages = 1;
                self.picture_more = None;
            }
        } else if !live && self.outputs.is_none() && !self.outputs_failed {
            self.output_pictures = client.session_output_pictures(&session, None).and_then(Result::ok);
            let outputs = client.session_outputs(&session, None);
            self.take_outputs_with(match outputs { Ok(page) => Followed::Now(page), Err(error) => Followed::Failed(error) }, client.clone(), false, cx);
        }
        // Its side chats, sessions of their own its box lists beside it.
        if !self.shows(Section::SideChats, cx) || !client.gate().has(kuvo_box::side_chats::SIDE_CHATS) {
            self._side = None;
        } else if live && self._side.is_none() {
            let follow = client.follow_side_chats(&session);
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    let taken = this.update(cx, |this, cx| {
                        this.side_heard = true;
                        if let Followed::Now(sides) = update {
                            this.side = Some(sides);
                        }
                        cx.notify();
                    });
                    if taken.is_err() {
                        break;
                    }
                }
            });
            self._side = Some((follow, task));
        } else if !live && !self.side_heard {
            self.side = client.side_chats(&session).ok();
            self.side_heard = true;
        }
        // Its subagents, at work and done, for the compact row that opens the side panel's tab: the
        // list that tab reads. (Followed whatever the gate says now: read while its box starts
        // again, it says nothing yet, and the row would never be followed. A box without the list
        // turns it down, and the row isn't shown.)
        if !self.shows(Section::Subagents, cx) {
            self._subagents = None;
        } else if live && self._subagents.is_none() {
            let follow = client.follow_subagents(&session);
            let updates = follow.updates().clone();
            let task = cx.spawn(async move |this, cx| {
                while let Ok(update) = updates.recv().await {
                    let taken = this.update(cx, |this, cx| {
                        this.subagents_heard = true;
                        if let Followed::Now(list) = update {
                            this.subagents = Some(list);
                        }
                        cx.notify();
                    });
                    if taken.is_err() {
                        break;
                    }
                }
            });
            self._subagents = Some((follow, task));
        } else if !live && !self.subagents_heard {
            self.subagents = client.subagents(&session).ok();
            self.subagents_heard = true;
        }
        // Its wake-ups' schedule, read only while shown (or opened from its chip).
        // Its wake-ups and watches, whether or not it's a bot's: the section shows once its box
        // lists any.
        if !self.shows(Section::WakeUps, cx) {
            self.wake_schedule = None;
            self._wake_read = None;
        } else if self.wake_schedule.is_none() {
            let schedule = cx.new(|cx| WakeSchedule::embedded(self.wake_source.clone(), cx));
            self._wake_read = Some(cx.observe(&schedule, |_, _, cx| cx.notify()));
            self.wake_schedule = Some(schedule);
        }
    }

    fn with_source(activity: &Entity<WorkBars>, source: wakes::Source, nearest: BoxClient, cx: &mut Context<Self>) -> Self {
        let wake_source = source.clone();
        let wakes::Source { client, session, live, .. } = source;
        let sections = cx.new(|cx| Sections::new(nearest, live, cx));
        let finished_search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Filter finished sessions…"));
        let finished_search_sub = cx.subscribe(&finished_search, |this: &mut ActivityCard, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed = event {
                this.finished_limit = FINISHED_PAGE_SIZE;
                cx.notify();
            }
        });
        let mut card = Self {
            client: client.clone(),
            session,
            live,
            activity: activity.downgrade(),
            focus: cx.focus_handle(),
            drilldown: None,
            finished_filter: FinishedFilter::All,
            finished_limit: FINISHED_PAGE_SIZE,
            finished_search,
            _finished_search_sub: finished_search_sub,
            outputs: None,
            output_pictures: None,
            outputs_failed: false,
            thumbnails: HashMap::new(),
            thumb_requests: Vec::new(),
            strip_width: Default::default(),
            card_width: Default::default(),
            reading_thumbs: Vec::new(),
            preview: None,
            reading: None,
            more: None,
            loaded_pages: 1,
            picture_pages: 1,
            picture_more: None,
            _wake_read: None,
            wake_schedule: None,
            wake_source,
            _activity_subscription: cx.observe(activity, |this: &mut ActivityCard, activity, cx| {
                // (Kept for its conversation while another's shows: it reads nothing meanwhile.)
                if this.paused {
                    return;
                }
                this.wake_source = activity.read(cx).wake_source();
                cx.notify();
            }),
            _outputs: None,
            _output_pictures: None,
            side: None,
            side_heard: false,
            _side: None,
            subagents: None,
            subagents_heard: false,
            _subagents: None,
            // (A section shown starts what it follows, its context read; one hidden stops.)
            _sections: cx.observe(&sections, |this: &mut ActivityCard, _, cx| {
                this.follow_shown(cx);
                let context = this.shows(Section::Context, cx);
                this.activity.update(cx, |bars, cx| {
                    if context && !bars.context_heard { bars.read_context(cx) }
                }).ok();
                cx.notify();
            }),
            sections,
            customizing: false,
            paused: false,
            _conversation: None,
            #[cfg(feature = "stand-in")]
            held_loading: false,
            pointed: None,
        };
        // (Its conversation's pictures, drawn again as they change, while the column is there.)
        card._conversation = activity.read(cx).conversation.as_ref().and_then(WeakEntity::upgrade).map(|view| cx.observe(&view, |_, _, cx| cx.notify()));
        card.follow_shown(cx);
        card
    }

    /// Every section has what its box said (or that it couldn't say): until then the popover
    /// shows it loading, so nothing moves as each arrives.
    fn loaded(&self, bars: &WorkBars, cx: &App) -> bool {
        #[cfg(feature = "stand-in")]
        if self.held_loading {
            return false;
        }
        bars.heard()
            && (bars.context_heard || bars.context_reads == 0)
            && (!self.shows(Section::Outputs, cx) || self.outputs.is_some() || self.outputs_failed)
            && (self._side.is_none() || self.side_heard)
            && (self._subagents.is_none() || self.subagents_heard)
            && self.wake_schedule.as_ref().is_none_or(|schedule| schedule.read(cx).is_read())
            && self.sections.read(cx).heard()
    }

    /// Whether it shows `section`, as chosen.
    fn shows(&self, section: Section, cx: &App) -> bool {
        self.sections.read(cx).shows(section, cx)
    }

    /// The conversation's side chats, the latest first as its box lists them, each opening its tab
    /// in the side panel (as Codex's: a chat bubble and its title; "Answering…" while it is).
    fn side_chats(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let sides = &self.side.as_ref().filter(|side| !side.sides.is_empty())?.sides;
        let c = cx.theme().colors.clone();
        let mut rows: Vec<AnyElement> = sides.iter().take(INLINE_ROWS).map(|side| self.side_chat_row(side, cx)).collect();
        rows.extend(self.show_all_row(Listed::SideChats, sides.len(), cx));
        let count = div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(sides.len().to_string()).into_any_element();
        Some(self.section(bars, Section::SideChats, Some(count), None, rows, cx))
    }

    /// A side chat's row, opening its tab in the side panel.
    fn side_chat_row(&self, side: &kuvo_box::side_chats::SideChat, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = side.session.clone();
        let mut row = TextRow::truncated(format!("activity-side-chat-{id}"), side.title.clone())
            .debug_selector(format!("activity-side-chat-{id}"))
            .leading(slot(Icon::new(IconName::Message).size(IconSize::Nav).color(c.icon)));
        if side.running {
            row = row.trailing(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Answering…"));
        }
        popover_row(row, cx).on_click(cx.listener(move |this, _, window, cx| {
            this.open_in_panel(crate::panel::Arrival::SideChat(id.clone()), window, cx);
        })).into_any_element()
    }

    /// "Show all 216" under a section's first few rows, opening all of them in a list of their
    /// own; none where it shows them all.
    fn show_all_row(&self, listed: Listed, count: usize, cx: &Context<Self>) -> Option<AnyElement> {
        if count <= INLINE_ROWS {
            return None;
        }
        let c = cx.theme().colors.clone();
        let hover = c.hover;
        let selector = format!("activity-show-all-{}", listed.slug());
        Some(div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex_none()
            .h(ROW_HEIGHT)
            .px(ROW_SIDE)
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .focus_visible(move |d| d.bg(hover).border_1().border_color(c.accent))
            .flex()
            .items_center()
            .justify_between()
            .text_ui(TypeSize::Small)
            .text_color(c.text_faint)
            .child(format!("Show all {count}"))
            .child(kuvo_ui::OpensMark::new().small())
            .on_click(cx.listener(move |this, _, window, cx| this.show_all(listed, window, cx)))
            .into_any_element())
    }

    fn show_all(&mut self, listed: Listed, window: &mut Window, cx: &mut Context<Self>) {
        self.drilldown = Some(Drilldown::All(listed));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Whether its headings have room for their longer words, as wide as it was last drawn.
    fn roomy(&self) -> bool {
        let width = self.card_width.get();
        width <= px(0.) || width >= CARD_ROOMY
    }

    /// A heading's counts as its box words them, what waits on you in the attention colour; the
    /// others give way as room runs out, never that one.
    fn counts_meta(&self, selector: &str, pieces: &[CountPiece], cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let roomy = self.roomy();
        let all = format!("{selector}-{}", counts_line(pieces, roomy).0);
        div().debug_selector(move || all).w_full().min_w_0().flex().overflow_hidden()
            .text_ui(TypeSize::Caption).text_color(c.text_faint)
            .children(pieces.iter().map(|piece| {
                let words = piece.fitting(roomy).to_owned();
                let selector = format!("{selector}-{}", if piece.attention { "waiting" } else { "working" });
                let part = div().debug_selector(move || selector);
                if piece.attention { part.flex_none().text_color(c.warning_text).child(words) } else { part.min_w_0().truncate().child(words) }
            }))
            .into_any_element()
    }

    /// Its subagents in one row, as Codex's: their marks and how many work, wait on you and are
    /// done ("2 working · 6 done"), opening the side panel's Subagents tab. Only as the box lists
    /// them for that tab (`kuvo/work/subagents`), so the two never disagree (#5601); none until
    /// it has.
    fn subagents(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let list = self.subagents.as_ref()?;
        let working = !list.active.is_empty();
        if !working && list.done.is_empty() { return None; }
        let providers: Vec<_> = if working {
            list.active.iter().map(|row| row.provider.as_deref()).collect()
        } else {
            list.done.iter().map(|row| row.provider.as_deref()).collect()
        };
        let mut seen = HashSet::new();
        let marks = providers.into_iter().map(|p| p.and_then(session_mark))
            .filter(|mark| seen.insert(mark.map(|m| m.0))).take(SUBAGENT_MARKS).map(|mark| match mark {
                Some((service, path, color)) => (format!("activity-subagents-mark-{service}"), Some(Mark::new(path).color(color.unwrap_or(c.text)))),
                None => ("activity-subagents-mark-unknown".to_owned(), None),
            });
        let icons = kuvo_ui::limits::provider_stack(marks, cx);
        let (label, attention) = counts_line(&if working { list.heading() } else { list.row() }, self.roomy());
        let hover = c.hover;
        let row = div()
            .id("activity-subagents-row")
            .debug_selector(|| "activity-subagents-row".into())
            .w_full()
            .min_w_0()
            .h(px(30.))
            .px(ROW_SIDE)
            .flex()
            .items_center()
            .gap(space::S2)
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |d| d.bg(hover))
            .focus_visible(|d| d.bg(hover).border_1().border_color(c.accent))
            .tooltip(|_, cx| Tooltip::new("Open Subagents in the side panel").build(cx))
            .child(icons)
            .child({
                let selector = if working { "activity-subagents-working" } else { "activity-subagents-done" }.to_owned();
                div().debug_selector(move || selector).flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text)
                    .child(kuvo_ui::small::status_words(label, attention, cx))
            })
            .when(working && !list.done.is_empty(), |row| {
                row.child(div().debug_selector(|| "activity-subagents-done".into()).flex_none()
                    .text_ui(TypeSize::Small).text_color(c.text_muted).child(counts_line(&list.row(), self.roomy()).0))
            })
            .child(kuvo_ui::OpensMark::new().small())
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_in_panel(crate::panel::Arrival::Subagents(None), window, cx);
            }))
            .into_any_element();
        Some(self.section(bars, Section::Subagents, None, None, vec![row], cx))
    }

    fn show_outputs_kind(&mut self, kind: OutputKind, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(activity) = self.activity.upgrade() {
            let bars = activity.read(cx);
            let (client, live) = (bars.client.clone(), bars.live);
            self.show_outputs_kind_with(kind, client, live, window, cx);
        } else {
            self.drilldown = Some(Drilldown::Outputs(kind));
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn show_outputs_kind_with(
        &mut self,
        kind: OutputKind,
        client: BoxClient,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drilldown = Some(Drilldown::Outputs(kind));
        window.focus(&self.focus, cx);
        if kind == OutputKind::Images {
            self.read_thumbnails(client, live, cx);
        }
        cx.notify();
    }

    fn show_finished_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drilldown = Some(Drilldown::FinishedSessions);
        self.finished_filter = FinishedFilter::All;
        self.finished_limit = FINISHED_PAGE_SIZE;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn thumb_budget(&self) -> usize {
        if matches!(self.drilldown, Some(Drilldown::Outputs(OutputKind::Images))) {
            GRID_THUMB_LIMIT
        } else {
            STRIP_IMAGES
        }
    }

    fn read_thumbnails(&mut self, client: BoxClient, live: bool, cx: &mut Context<Self>) {
        let Some(page) = self.output_pictures.as_ref().or(self.outputs.as_ref()) else { return };
        let limit = self.thumb_budget();
        let visible_ids: HashSet<&str> = page
            .artifacts
            .iter()
            .filter(|a| output_kind(a) == OutputKind::Images)
            .take(limit)
            .map(|a| a.id.as_str())
            .collect();
        self.thumbnails.retain(|id, _| visible_ids.contains(id.as_str()));

        let pending: Vec<_> = page.artifacts.iter().filter(|a| output_kind(a) == OutputKind::Images).take(limit)
            .filter(|a| self.thumbnails.get(&a.id).is_none_or(|(version, img)| *version != a.latest || img.is_none()))
            .cloned().collect();
        let keys: Vec<_> = pending.iter().map(|a| (a.id.clone(), a.latest.clone())).collect();
        if keys.is_empty() {
            self.thumb_requests.clear();
            self.reading_thumbs.clear();
            return;
        }
        if self.thumb_requests == keys {
            return;
        }
        self.thumb_requests = keys;
        if !live {
            for artifact in pending {
                let (id, n, image) = read_thumbnail(&client, artifact);
                self.thumbnails.insert(id, (n, image));
            }
            self.thumb_requests.clear();
            return;
        }
        self.reading_thumbs = pending.into_iter().map(|artifact| {
            let client = client.clone();
            let task = cx.background_executor().spawn(async move { read_thumbnail(&client, artifact) });
            cx.spawn(async move |this, cx| {
                let (id, version, image) = task.await;
                this.update(cx, |this, cx| {
                    this.thumb_requests.retain(|(reading, _)| reading != &id);
                    this.thumbnails.insert(id, (version, image));
                    cx.notify();
                }).ok();
            })
        }).collect();
    }

    fn picture_page(&self) -> Option<&Outputs> {
        self.output_pictures.as_ref().or(self.outputs.as_ref())
    }

    fn take_output_pictures(&mut self, page: Outputs, client: BoxClient, cx: &mut Context<Self>) {
        if self.picture_pages == 1 {
            self.output_pictures = Some(page);
            self.read_thumbnails(client, self.live, cx);
            cx.notify();
            return;
        }
        let (session, pages) = (self.session.clone(), self.picture_pages);
        let fetch = client.clone();
        let task = cx.background_executor().spawn(async move {
            refresh_outputs(page, pages, |cursor| fetch.session_output_pictures(&session, Some(cursor)).ok_or(())?.map_err(|_| ()))
        });
        self.picture_more = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.picture_more = None;
                if let Ok(page) = result {
                    this.output_pictures = Some(page);
                    this.read_thumbnails(client, this.live, cx);
                }
                cx.notify();
            }).ok();
        }));
    }

    fn more_output_pictures(&mut self, cx: &mut Context<Self>) {
        if self.picture_more.is_some() { return; }
        let Some(before) = self.output_pictures.as_ref().and_then(|page| page.next.clone()) else { return };
        let (client, session) = (self.client.clone(), self.session.clone());
        let fetch = client.clone();
        self.picture_pages += 1;
        let task = cx.background_executor().spawn(async move { fetch.session_output_pictures(&session, Some(&before)) });
        self.picture_more = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.picture_more = None;
                match result {
                    Some(Ok(page)) => if let Some(pictures) = &mut this.output_pictures {
                        append_outputs(pictures, page);
                        this.read_thumbnails(client, this.live, cx);
                    },
                    _ => this.picture_pages -= 1,
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    fn take_outputs(&mut self, update: Followed<Outputs>, cx: &mut Context<Self>) {
        let Some(activity) = self.activity.upgrade() else { return };
        let bars = activity.read(cx);
        let (client, live) = (bars.client.clone(), bars.live);
        self.take_outputs_with(update, client, live, cx);
    }

    fn take_outputs_with(&mut self, update: Followed<Outputs>, client: BoxClient, live: bool, cx: &mut Context<Self>) {
        match update {
            Followed::Now(page) if self.loaded_pages > 1 => {
                let Some(activity) = self.activity.upgrade() else { return };
                let bars = activity.read(cx);
                let (session, pages) = (bars.session.clone(), self.loaded_pages);
                let fetch_client = client.clone();
                let task = cx.background_executor().spawn(async move {
                    refresh_outputs(page, pages, |cursor| fetch_client.session_outputs(&session, Some(cursor)))
                });
                self.more = Some(cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| {
                        this.more = None;
                        match result {
                            Ok(outputs) => {
                                this.outputs = Some(outputs);
                                this.outputs_failed = false;
                                this.read_thumbnails(client, live, cx);
                            }
                            Err(_) => this.outputs_failed = true,
                        }
                        cx.notify();
                    }).ok();
                }));
            }
            Followed::Now(page) => {
                self.outputs = Some(page);
                self.outputs_failed = false;
                self.read_thumbnails(client, live, cx);
            }
            Followed::Failed(_) => self.outputs_failed = true,
        }
        cx.notify();
    }

    fn more_outputs(&mut self, cx: &mut Context<Self>) {
        if self.more.is_some() { return; }
        let Some(before) = self.outputs.as_ref().and_then(|page| page.next.clone()) else { return };
        let Some(activity) = self.activity.upgrade() else { return };
        let bars = activity.read(cx);
        let (client, session, live) = (bars.client.clone(), bars.session.clone(), bars.live);
        let fetch_client = client.clone();
        self.loaded_pages += 1;
        let task = cx.background_executor().spawn(async move { fetch_client.session_outputs(&session, Some(&before)) });
        self.more = Some(cx.spawn(async move |this, cx| {
            let answer = task.await;
            this.update(cx, |this, cx| {
                this.more = None;
                match answer {
                    Ok(page) => if let Some(outputs) = &mut this.outputs {
                        append_outputs(outputs, page);
                        this.outputs_failed = false;
                        this.read_thumbnails(client, live, cx);
                    },
                    Err(_) => { this.loaded_pages -= 1; this.outputs_failed = true; }
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    fn open_image_output(&mut self, artifact_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(activity) = self.activity.upgrade() else { return };
        let bars = activity.read(cx);
        let client = bars.client.clone();
        let return_focus = bars.trigger_focus.clone();
        let here = client.here();
        let page = if matches!(self.drilldown, Some(Drilldown::Outputs(kind)) if kind != OutputKind::Images) {
            self.outputs.as_ref()
        } else {
            self.picture_page()
        };
        let images: Vec<Artifact> = page
            .map(|page| page.artifacts.iter().filter(|a| output_kind(a) == OutputKind::Images).cloned().collect())
            .unwrap_or_default();
        if images.is_empty() {
            return;
        }
        let active = images.iter().position(|a| a.id == artifact_id).unwrap_or(0);
        let items: Vec<crate::image_viewer::ViewerItem> = images
            .into_iter()
            .map(|artifact| {
                let id = artifact.id.clone();
                let name = artifact.name.clone();
                let local_path = (here && artifact.gone.is_none() && !artifact.path.is_empty())
                    .then(|| std::path::PathBuf::from(&artifact.path));
                let load_client = client.clone();
                let loader: std::sync::Arc<dyn Fn() -> crate::pictures::Read + Send + Sync> =
                    std::sync::Arc::new(move || {
                        match load_client.artifact_bytes(&artifact) {
                            Ok(bytes) => crate::pictures::shown(bytes),
                            Err(kuvo_box::Error::NotFound) => crate::pictures::Read::Missing,
                            Err(kuvo_box::Error::Refused(refusal)) if matches!(refusal.status, 404 | 410) => {
                                crate::pictures::Read::Missing
                            }
                            Err(_) => crate::pictures::Read::Failed {
                                why: "Couldn’t load this image.".into(),
                                again: true,
                            },
                        }
                    });
                crate::image_viewer::ViewerItem {
                    id,
                    name,
                    caption: None,
                    source_tag: "Outputs".into(),
                    local_path,
                    read: crate::pictures::Read::Reading,
                    loader: Some(loader),
                }
            })
            .collect();
        crate::image_viewer::open(
            crate::image_viewer::OpenRequest {
                items,
                active,
                return_focus: Some(return_focus),
                on_change: None,
            },
            window,
            cx,
        );
    }

    fn open_output(&mut self, artifact: &Artifact, window: &mut Window, cx: &mut Context<Self>) {
        if output_kind(artifact) == OutputKind::Images {
            self.open_image_output(&artifact.id, window, cx);
            return;
        }
        let Some(activity) = self.activity.upgrade() else { return };
        let client = activity.read(cx).client.clone();
        let artifact = artifact.clone();
        window.focus(&self.focus, cx);
        self.preview = Some((artifact.name.clone(), Preview::Loading));
        let task = cx.background_executor().spawn(async move { read_preview(&client, &artifact) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let preview = task.await;
            this.update(cx, |this, cx| {
                if let Some((_, shown)) = &mut this.preview {
                    *shown = preview;
                    cx.notify();
                }
            }).ok();
        }));
        cx.notify();
    }

    /// Whether its column is on screen: hidden, it follows nothing (shown again, what its sections
    /// need is followed again), and its conversation's button says which.
    pub fn set_shown(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.paused != !on {
            self.paused = !on;
            if on {
                if let Some(activity) = self.activity.upgrade() {
                    self.wake_source = activity.read(cx).wake_source();
                }
                self.follow_shown(cx);
            } else {
                self._outputs = None;
                self._output_pictures = None;
                self._side = None;
                self._subagents = None;
                self.wake_schedule = None;
                self._wake_read = None;
            }
        }
        self.activity.update(cx, |bars, cx| bars.set_shown(on, cx)).ok();
    }

    /// Back to its sections from a row opened in it, Customize, or a list of all (Escape).
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.preview.take().is_none() && !std::mem::take(&mut self.customizing) {
            self.drilldown = None;
        }
        cx.notify();
    }

    /// The measured context and, where offered, this conversation's summary point.
    fn context_strip(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let context = bars.context;
        let summarize = bars.summarize.as_ref().map(|(_, control)| control);
        if context.is_none() && summarize.is_none() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let near = bars.drag_summary.is_none() && context.as_ref().is_some_and(context_near);
        let slider = context.and_then(|size| {
            use kuvo_ui::limits::{Change, LimitSlider, adjustable};
            let control = summarize.filter(|control| control.can)?;
            let limit = control.effective?;
            let window = size.window.filter(|w| *w >= 50_000)?;
            let max = control.max_tokens.unwrap_or(window).min(window) / 1000;
            if max < 50 { return None; }
            let position = bars.drag_summary.unwrap_or(limit) as f32 / window as f32;
            let dragging = bars.drag_summary.is_some();
            let strip = LimitSlider {
                reading: size.used as f32 / window as f32, position, dragging,
                fill: if near { c.warning } else { c.text_muted },
                ink: if dragging { c.accent } else if near { c.warning } else { c.text },
                selector: None,
            }.strip(cx);
            if bars.saving_summary { return Some(strip.into_any_element()); }
            let activity = self.activity.clone();
            let reset = activity.clone();
            let strip = strip.when(control.can_follow, |d| d.on_mouse_down(gpui::MouseButton::Right, move |_, _, cx| {
                reset.update(cx, |bars, cx| bars.save_summary(String::new(), cx)).ok();
                cx.stop_propagation();
            }));
            let snap = move |x: f32| (((x * window as f32 / 5000.).round() as u64) * 5).clamp(50, max);
            let hint = if control.can_follow { "Drag to adjust. Right-click to follow Settings." } else { "Drag to adjust the summary limit." };
            Some(adjustable(strip, "activity-summary-slider".into(), dragging, position, 5000. / window as f32,
                move |event, _, cx| {
                    activity.update(cx, |bars, cx| {
                        bars.drag_summary = match event {
                            Change::Preview(x) => Some(snap(x) * 1000),
                            Change::Commit(x) => {
                                if snap(x) * 1000 != limit { bars.save_summary(snap(x).to_string(), cx); }
                                None
                            }
                            Change::Cancel => None,
                        };
                        cx.notify();
                    }).ok();
                }).tooltip(move |_, cx| Tooltip::new(hint).build(cx)).into_any_element())
        });
        let figures = context.as_ref().map(|context| {
            let words = bars.drag_summary.map_or_else(|| context_words(context), |at| format!("Limit {}", short_tokens(at)));
            let selector = format!("activity-context-words-{words}");
            div()
                .debug_selector(move || selector)
                .text_ui(TypeSize::Caption)
                .text_color(if bars.drag_summary.is_some() { c.accent_text } else if near { c.warning_text } else { c.text_faint })
                .child(words)
        });
        // (A quiet title, as every section's, and how full it is at the right.)
        let top = div().h(px(24.)).min_w_0().flex().items_center().justify_between().gap(space::S1_5)
            .child(div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(Section::Context.title()))
            .children(figures);
        // (Where the box doesn't offer the point to pick, near it says so on a line of its own.)
        let note = context.and_then(|context| context.summarize_at).filter(|_| near && summarize.is_none()).map(|at| {
            div().debug_selector(|| "activity-context-near".into()).text_ui(TypeSize::Caption).text_color(c.warning_text)
                .child(format!("Summarizes at {}", short_tokens(at)))
        });
        let row = summarize.filter(|_| slider.is_none()).map(|control| div().pt(space::S0_5).child(self.summarize_row(bars, control, near, cx)));
        Some(div()
            .debug_selector(|| "activity-context".into())
            .px(ROW_SIDE)
            .pb(space::S1)
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(top)
            .children(slider.or_else(|| context.as_ref().and_then(|context| context_bar(context, cx))))
            .children(note)
            .children(row)
            .children(bars.summarize_failure.clone().map(|why| kuvo_ui::Notice::said("activity-summarize-failure", kuvo_ui::Tone::Error, why)))
            .into_any_element())
    }

    fn summarize_row(&self, bars: &WorkBars, control: &Summarize, near: bool, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let row = div().h(px(28.)).flex().items_center()
            .when(near, |d| d.debug_selector(|| "activity-context-near".into()))
            .text_ui(TypeSize::Caption)
            .text_color(if near { c.warning_text } else { c.text_muted });
        let busy = bars.saving_summary;
        if let Some((field, _)) = &bars.summary_edit {
            let typed = field.read(cx).text().trim();
            let input = kuvo_ui::TextInput::new(field).width(px(76.)).min_height(px(26.))
                .when(!typed.is_empty() && !typed.to_ascii_lowercase().ends_with(&control.suffix), |input| input.unit(control.suffix.clone())).error_shown_elsewhere();
            return row.gap(space::S2)
                .child(control.label.clone())
                .child(div().flex_1())
                .child(input)
                .child(Button::new("summary-save", "Save").size(ButtonSize::Small).disabled(busy || !control.can)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.activity.update(cx, |bars, cx| {
                            if let Some((field, _)) = &bars.summary_edit {
                                bars.save_summary(field.read(cx).text().to_owned(), cx);
                            }
                        }).ok();
                    })))
                .into_any_element();
        }
        let action = |id: &'static str, label: &'static str| Button::new(id, label).ghost().quiet().size(ButtonSize::Small).disabled(busy);
        let selector = format!("summary-{}", control.line);
        row.child(div().debug_selector(move || selector).flex_1().min_w_0().truncate().child(control.line.clone()))
            .when(control.can, |row| row.child(div().mr(-space::S2).flex_none().flex()
                .when(control.can_follow, |d| d.child(action("summary-reset", "Reset").tooltip(control.follow_title.clone())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.activity.update(cx, |bars, cx| bars.save_summary(String::new(), cx)).ok();
                    }))))
                .child(action("summary-change", "Change").on_click(cx.listener(|this, _, window, cx| {
                    this.activity.update(cx, |bars, cx| bars.edit_summary(window, cx)).ok();
                })))))
            .into_any_element()
    }

    fn outputs(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let artifacts = self.outputs.as_ref().map(|page| page.artifacts.as_slice()).unwrap_or(&[]);
        let has_next = self.outputs.as_ref().is_some_and(|page| page.next.is_some());

        if self.outputs_failed && artifacts.is_empty() {
            let note = kuvo_ui::CouldntLoad::new("activity-outputs-failed", "Couldn’t read outputs.").then("They show again once its computer answers.").dense().into_any_element();
            return Some(self.section(bars, Section::Outputs, None, None, vec![note], cx));
        }

        // Never render an "Outputs" heading over an empty body. (A computer that didn't answer, or
        // runs an older Kuvo, adds nothing here: its outputs show once it answers.)
        if artifacts.is_empty() {
            return None;
        }

        let picture_artifacts = self.output_pictures.as_ref().map_or(artifacts, |page| page.artifacts.as_slice());
        let images: Vec<&Artifact> = picture_artifacts.iter().filter(|a| output_kind(a) == OutputKind::Images).collect();
        let files: Vec<&Artifact> = artifacts.iter().filter(|a| output_kind(a) != OutputKind::Images).collect();
        let hidden_files = &files[RECENT_FILES.min(files.len())..];
        let hidden_docs = hidden_files.iter().filter(|a| output_kind(a) == OutputKind::Docs).count();
        let hidden_data = hidden_files.iter().filter(|a| output_kind(a) == OutputKind::Data).count();
        let hidden_code = hidden_files.iter().filter(|a| output_kind(a) == OutputKind::Code).count();
        let has_hidden_files = hidden_docs + hidden_data + hidden_code > 0;

        // (How many there are in all, as the box counts them: never the page read, which stops at a
        // page's size; none where the box doesn't say.)
        let count = self.outputs.as_ref().and_then(|page| page.total).map(|total| div().debug_selector(move || format!("activity-outputs-count-{total}")).text_ui(TypeSize::Caption).text_color(c.text_faint).child(total.to_string()).into_any_element());

        // Its latest pictures in one row, as many as the card's width holds: those past the row's
        // end wrap onto a second row that's never shown.
        // (As many as the row held when it was last drawn: 3 until it's measured.)
        let width = self.strip_width.get();
        let gap = space::S1_5;
        let fits = if width > px(0.) { (((width + gap) / (px(TILE.0) + gap)).floor() as usize).clamp(1, STRIP_IMAGES) } else { STRIP_FITS_NARROWEST };
        let visible_images: Vec<&Artifact> = images.iter().take(fits).copied().collect();
        // ("View all" only where there's more than the card shows: more pictures than its row
        // holds, more files, or another page.)
        let can_see_all = images.len() > fits || has_hidden_files || has_next;
        // How many pictures there are past the row's: the box's count of all of them less those shown,
        // said on the last; no number where the box doesn't count them.
        let picture_total = self.output_pictures.as_ref().and_then(|page| page.image_total.or(page.total)).or_else(|| self.outputs.as_ref().and_then(|page| page.image_total));
        let more_images = picture_total.map(|total| total.saturating_sub(visible_images.len())).filter(|more| *more > 0);
        let last = visible_images.len().saturating_sub(1);
        let measured = self.strip_width.clone();
        let media_strip = (!visible_images.is_empty()).then(|| {
            div()
                .debug_selector(|| "activity-media-strip".into())
                .relative()
                // (As wide as the card, never its tiles: it says how many fit.)
                .min_w_0()
                .mx(space::S2)
                .mt(space::S1)
                .mb(space::S1_5)
                .h(px(TILE.1))
                .overflow_hidden()
                .flex()
                .flex_nowrap()
                .gap(gap)
                .child(gpui::canvas(
                    {
                        let measured = measured.clone();
                        move |bounds, window, cx| {
                            // (Drawn again once this frame's drawn: a refresh while it's drawn does nothing.)
                            if measured.replace(bounds.size.width) != bounds.size.width {
                                window.defer(cx, |window, _| window.refresh());
                            }
                        }
                    },
                    |_, _, _, _| {},
                ).absolute().size_full())
                .children(visible_images.into_iter().enumerate().map(|(at, artifact)| {
                    let selector = format!("activity-output-{}", artifact.id);
                    let full_name = artifact.name.clone();
                    let thumb = self.thumbnails.get(&artifact.id).and_then(|(_, img)| img.clone());
                    let clicked = artifact.clone();
                    let says_more = more_images.filter(|_| at == last);
                    let tile = tile(selector, thumb, cx)
                        .relative()
                        .tooltip(move |_, cx| Tooltip::new(full_name.clone()).build(cx))
                        .children(says_more.map(|more| {
                            let selector = format!("activity-pictures-more-{more}");
                            div()
                                .debug_selector(move || selector)
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .bg(c.element_raised.opacity(0.86))
                                .text_ui(TypeSize::Caption)
                                .text_color(c.text)
                                .child(div().medium().child(format!("+{more}")))
                                .child(div().text_color(c.text_muted).child("more"))
                        }));
                    // (The last, saying more: it opens all of them.)
                    if says_more.is_some() {
                        tile.on_click(cx.listener(|this, _, window, cx| this.show_outputs_kind(OutputKind::Images, window, cx)))
                    } else {
                        tile.on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
                    }
                }))
        });

        // "View all", a muted row saying what else there is ("41 more docs · 96 code").
        let mut rest: Vec<String> = [(hidden_docs, "doc", "docs"), (hidden_data, "data", "data"), (hidden_code, "code", "code")]
            .into_iter()
            .filter(|(n, _, _)| *n > 0)
            .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
            .collect();
        if let Some(first) = rest.first_mut() {
            *first = first.replacen(' ', " more ", 1);
        }
        let view_all = can_see_all.then(|| {
            // ("View all" whole; what else there is at the row's end, giving way in a narrow card.)
            let hover = c.hover;
            div()
                .id("activity-see-all-outputs")
                .debug_selector(|| "activity-see-all-outputs".into())
                .w_full()
                .min_w_0()
                .flex_none()
                .h(ROW_HEIGHT)
                .px(ROW_SIDE)
                .flex()
                .items_center()
                .gap(space::S2)
                .overflow_hidden()
                .rounded(radius::NAV)
                .tab_index(0)
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .focus_visible(move |d| d.bg(hover).border_1().border_color(c.accent))
                .text_ui(TypeSize::Small)
                .text_color(c.text_faint)
                .child(slot(Icon::new(IconName::List).size(IconSize::Nav).color(c.text_faint)))
                .child(div().flex_none().child("View all"))
                .children((!rest.is_empty()).then(|| div().flex_1().min_w_0().truncate().text_right().text_ui(TypeSize::Caption).child(rest.join(" · "))))
                .on_click(cx.listener(|this, _, window, cx| this.show_outputs_kind(OutputKind::All, window, cx)))
                .into_any_element()
        });

        let folders = telling_folders(artifacts);
        let body = media_strip.map(IntoElement::into_any_element).into_iter()
            .chain(files.iter().take(RECENT_FILES).map(|artifact| self.file_row(artifact, &folders, cx).into_any_element()))
            .chain(view_all)
            .collect();
        Some(self.section(bars, Section::Outputs, count, None, body, cx))
    }

    /// One of the card's sections: a quiet title with what's in it said once beside it (`meta`,
    /// faint), `trailing` at its end. A click on the title folds it away and back (a chevron shows
    /// as you point at it); folded, only the title stays, its words still saying what's under it.
    /// Kept as the user left it.
    fn section(
        &self,
        bars: &WorkBars,
        section: Section,
        meta: Option<AnyElement>,
        trailing: Option<AnyElement>,
        body: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (key, title) = (section.id(), section.title());
        let collapsed = bars.is_folded(Fold::Section(section), cx);
        let fold_id = format!("activity-fold-{key}");
        let fold_selector = fold_id.clone();
        let header_selector = format!("activity-{key}-header");
        let selector = format!("activity-{key}");
        let group: SharedString = format!("activity-fold-{key}-group").into();
        let toggle = div()
            .id(SharedString::from(fold_id))
            .debug_selector(move || fold_selector)
            .group(group.clone())
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(space::S1_5)
            .pl(ROW_SIDE)
            // (Room for its chevron at its end, so it covers no words.)
            .pr(px(18.))
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(|d| d.bg(c.hover))
            .focus_visible(|d| d.bg(c.hover).border_1().border_color(c.accent))
            .tooltip(move |_, cx| Tooltip::new(if collapsed { format!("Show {title}") } else { format!("Hide {title}") }).build(cx))
            .child(div().debug_selector(move || format!("activity-{key}-title-{title}")).flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(title))
            .children(meta.map(|meta| div().min_w_0().truncate().child(meta)))
            // (Over the heading's end, taking none of its room: its words have all of it.)
            .child(
                div().absolute().top_0().bottom_0().right(px(4.)).flex().items_center()
                    .invisible().group_hover(group, |d| d.visible()).when(collapsed, |d| d.visible()).child(
                    kuvo_ui::Disclosure::new(!collapsed),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.activity.update(cx, |bars, cx| bars.fold(Fold::Section(section), cx)).ok();
                cx.notify();
            }));
        div()
            .debug_selector(move || selector)
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.))
            .child(
                div()
                    .debug_selector(move || header_selector)
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .child(toggle)
                    .children(trailing.map(|trailing| div().flex_none().child(trailing))),
            )
            .when(!collapsed, |d| d.children(body))
            .into_any_element()
    }

    /// A file it made, opening its preview: its name, and its folder beside it where another
    /// listed has the same name (two `fleet.rs`, one in `src`, one in `tests`).
    fn file_row(&self, artifact: &Artifact, folders: &HashMap<String, String>, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        let c = cx.theme().colors.clone();
        let selector = format!("activity-output-{}", artifact.id);
        let clicked = artifact.clone();
        let mut row = TextRow::truncated(selector.clone(), kuvo_ui::middle_cut(&artifact.name, 34))
            .debug_selector(selector)
            .leading(slot(Icon::new(output_icon(artifact)).size(IconSize::Nav).color(c.icon)))
            .trailing(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(ext_tag(&artifact.name)));
        if let Some(folder) = folders.get(&artifact.id) {
            row = row.secondary(folder.clone(), false, Some(c.text_faint)).secondary_size(TypeSize::Caption);
        }
        popover_row(row, cx).on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
    }

    fn all_outputs_view(&self, active_kind: OutputKind, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let artifacts = self.outputs.as_ref().map(|page| page.artifacts.as_slice()).unwrap_or(&[]);
        let folders = telling_folders(artifacts);
        let picture_artifacts = self.picture_page().map(|page| page.artifacts.as_slice()).unwrap_or(&[]);
        let has_next = if active_kind == OutputKind::Images {
            self.picture_page().is_some_and(|page| page.next.is_some())
        } else {
            self.outputs.as_ref().is_some_and(|page| page.next.is_some())
        };
        // (How many of a kind there are: the box's count of all of them where it gives one; the
        // pages read where they are all there is; else none, never a page's length as the count.)
        let (outputs_page, pictures_page) = (self.outputs.as_ref(), self.picture_page());
        let count_of = |k: OutputKind| -> Option<usize> {
            let (loaded, said, counted, more) = match k {
                OutputKind::All => (artifacts.len(), outputs_page.and_then(|page| page.total), outputs_page.is_some_and(|page| page.total.is_some()), outputs_page.is_some_and(|page| page.next.is_some())),
                OutputKind::Images => (
                    picture_artifacts.iter().filter(|a| output_kind(a) == k).count(),
                    pictures_page.and_then(|page| if self.output_pictures.is_some() { page.image_total.or(page.total) } else { page.image_total }),
                    pictures_page.is_some_and(|page| page.total.is_some()),
                    pictures_page.is_some_and(|page| page.next.is_some()),
                ),
                other => (artifacts.iter().filter(|a| output_kind(a) == other).count(), None, outputs_page.is_some_and(|page| page.total.is_some()), outputs_page.is_some_and(|page| page.next.is_some())),
            };
            // Only count a complete set of pages with a confirmed total.
            said.or((counted && !more).then_some(loaded))
        };

        let filtered: Vec<&Artifact> = match active_kind {
            OutputKind::All => artifacts.iter().collect(),
            OutputKind::Images => picture_artifacts.iter().filter(|a| output_kind(a) == active_kind).collect(),
            other => artifacts.iter().filter(|a| output_kind(a) == other).collect(),
        };

        let tabs = segmented(
            [OutputKind::All, OutputKind::Images, OutputKind::Docs, OutputKind::Data, OutputKind::Code]
                .into_iter()
                .filter(|&k| k == OutputKind::All || k == active_kind || count_of(k).is_none_or(|n| n > 0))
                .map(|kind| (format!("activity-outputs-tab-{}", kind.slug()), kind.label(), count_of(kind), kind))
                .collect(),
            active_kind,
            |this, kind, window, cx| this.show_outputs_kind(kind, window, cx),
            cx,
        );

        let body: AnyElement = if active_kind == OutputKind::Images {
            let names: Vec<&str> = filtered.iter().map(|a| a.name.as_str()).collect();
            let captions = strip_captions(&names);
            let grid_items: Vec<(&Artifact, String)> = filtered.iter().copied().zip(captions).collect();
            div()
                .id("activity-images-grid")
                .debug_selector(|| "activity-images-grid".into())
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(space::S2)
                .child(kuvo_ui::Divider::horizontal().strong())
                .when(grid_items.is_empty(), |d| {
                    d.child(kuvo_ui::Empty::new("activity-images-none", "No images yet.").dense())
                })
                .children(grid_items.chunks(3).map(|chunk| {
                    div()
                        .w_full()
                        .flex()
                        .gap(space::S2)
                        .children(chunk.iter().map(|(artifact, caption)| {
                            let selector = format!("activity-output-{}", artifact.id);
                            let full_name = artifact.name.clone();
                            let clicked = (*artifact).clone();
                            let preview = match self.thumbnails.get(&artifact.id).and_then(|(_, img)| img.as_ref()) {
                                Some(image) => kuvo_ui::picture(image.clone(), cx)
                                    .size_full()
                                    .rounded(radius::NAV - px(1.))
                                    .object_fit(gpui::ObjectFit::Cover)
                                    .into_any_element(),
                                None => div()
                                    .size_full()
                                    .bg(c.sunken)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new(IconName::Image).size(IconSize::Medium).color(c.icon))
                                    .into_any_element(),
                            };
                            div()
                                .id(SharedString::from(selector.clone()))
                                .debug_selector(move || selector)
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .cursor_pointer()
                                .tooltip(move |_, cx| Tooltip::new(full_name.clone()).build(cx))
                                .on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(74.))
                                        .rounded(radius::NAV)
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(c.border)
                                        .child(preview),
                                )
                                .child({
                                    let selector = format!("activity-output-caption-{caption}");
                                    div()
                                        .debug_selector(move || selector)
                                        .text_ui(TypeSize::Caption)
                                        .text_color(c.text_muted)
                                        .truncate()
                                        .child(caption.clone())
                                })
                        }))
                        .children((chunk.len()..3).map(|_| div().flex_1().min_w_0()))
                }))
                .when(!grid_items.is_empty(), |d| {
                    d.child(kuvo_ui::Divider::horizontal().strong()).child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::S1_5)
                                    .text_ui(TypeSize::Caption)
                                    .text_color(c.text_faint)
                                    .child(Icon::new(IconName::ExpandEditor).size(IconSize::XSmall).color(c.text_faint))
                                    .child("Click any image to open full screen"),
                            )
                            .children(has_next.then(|| {
                                Button::new("activity-more-outputs", "Load more…")
                                    .ghost()
                                    .quiet()
                                    .size(ButtonSize::Small)
                                    .loading(self.more.is_some() || self.picture_more.is_some())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.output_pictures.is_some() { this.more_output_pictures(cx); }
                                        else { this.more_outputs(cx); }
                                    }))
                            })),
                    )
                })
                .into_any_element()
        } else {
            div()
                .id("activity-all-outputs-list")
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .child(kuvo_ui::Divider::popover().mb(space::S1_5))
                .when(filtered.is_empty(), |d| d.child(kuvo_ui::Empty::new("activity-outputs-none", "No files of this kind.").dense().into_any_element()))
                .children(filtered.into_iter().map(|artifact| {
                    self.file_row(artifact, &folders, cx)
                }))
                .children(has_next.then(|| {
                    div().pt(space::S1).child(
                        Button::new("activity-more-outputs", "Load more…")
                            .ghost()
                            .quiet()
                            .size(ButtonSize::Small)
                            .loading(self.more.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.more_outputs(cx))),
                    )
                }))
                .into_any_element()
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::S2)
            .debug_selector(|| "activity-all-outputs".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S1)
                    .child(
                        Button::icon_only("activity-outputs-back", IconName::ChevronLeft, "Back to Activity")
                            .ghost()
                            .size(ButtonSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.drilldown = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Outputs"))
                    .children(count_of(active_kind).map(|n| {
                        div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(active_kind.count_label(n))
                    })),
            )
            .child(div().px(space::S1).child(tabs))
            .child(body)
            .into_any_element()
    }

    fn finished_sessions_view(&self, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let all_recent = &bars.recent_rows;
        let query = self.finished_search.read(cx).text().trim().to_ascii_lowercase();
        let failed_count = all_recent.iter().filter(|s| s.state == WorkState::Failed).count();
        let stopped_count = all_recent.iter().filter(|s| s.state == WorkState::Stopped).count();

        let filtered: Vec<&SessionRow> = all_recent
            .iter()
            .filter(|s| match self.finished_filter {
                FinishedFilter::All => true,
                FinishedFilter::Failed => s.state == WorkState::Failed,
                FinishedFilter::Stopped => s.state == WorkState::Stopped,
            })
            .filter(|s| query.is_empty() || s.title.to_ascii_lowercase().contains(&query))
            .collect();
        let shown_count = filtered.len().min(self.finished_limit);
        let has_more = filtered.len() > shown_count;

        let filter = segmented(
            vec![
                ("activity-finished-filter-all".into(), "All", Some(all_recent.len()), FinishedFilter::All),
                ("activity-finished-filter-failed".into(), "Failed", Some(failed_count), FinishedFilter::Failed),
                ("activity-finished-filter-stopped".into(), "Stopped", Some(stopped_count), FinishedFilter::Stopped),
            ],
            self.finished_filter,
            |this, filter, _, cx| {
                this.finished_filter = filter;
                this.finished_limit = FINISHED_PAGE_SIZE;
                cx.notify();
            },
            cx,
        );

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::S2)
            .debug_selector(|| "activity-finished-view".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S1)
                    .child(
                        Button::icon_only("activity-finished-back", IconName::ChevronLeft, "Back to Activity")
                            .ghost()
                            .size(ButtonSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.drilldown = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Finished sessions"))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(all_recent.len().to_string())),
            )
            .child(kuvo_ui::SearchField::new("activity-finished-search", &self.finished_search).filled().dense())
            .child(div().px(space::S1).child(filter))
            .child(
                div()
                    .id("activity-finished-list")
                    .w_full()
                    .min_w_0()
                    .pt(space::S1)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(filtered.is_empty(), |d| d.child(kuvo_ui::Empty::new("activity-finished-none", "No matching sessions.").dense().into_any_element()))
                    .children(filtered.iter().take(shown_count).map(|session| self.session_row(bars, session, false, cx)))
                    .when(has_more, |d| {
                        d.child(
                            div()
                                .pt(space::S2)
                                .px(ROW_SIDE)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_ui(TypeSize::Caption)
                                .text_color(c.text_faint)
                                .child(format!("Showing {shown_count} of {}", filtered.len()))
                                .child(
                                    Button::new("activity-finished-more", "Show older…")
                                        .ghost()
                                        .quiet()
                                        .size(ButtonSize::Small)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.finished_limit += FINISHED_PAGE_SIZE;
                                            cx.notify();
                                        })),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Its agent's mark (a bot's face); at work, with a thin ring turning around it, the only
    /// sign on its row that it works (the section's title says how many do).
    /// A session's mark: its bot's face, else its provider's or coding agent's mark as its box
    /// says it, in a slot as wide as the card's other icons; nothing in the slot where the box
    /// says none. No spinner: the section says how many work (#5380).
    fn avatar(&self, bars: &WorkBars, session: &SessionRow, location: &str, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let bot = bars.bot_look.as_ref().and_then(|lookup| lookup(&session.id, cx));
        let size = px(20.);
        let (label, face) = if let Some((id, look)) = bot {
            (format!("bot-{id}"), Some(crate::bot_face::still_avatar(&id, &look, kuvo_ui::bot::State::Idle, size - px(4.))))
        } else if let Some((service, path, color)) = session.provider.as_deref().and_then(session_mark) {
            (service.to_owned(), Some(Mark::new(path).size(px(16.)).color(color.unwrap_or(c.text)).into_any_element()))
        } else {
            ("none".into(), None)
        };
        let selector = format!("activity-{location}-avatar-{}-{label}", session.id);
        div().debug_selector(move || selector)
            .flex().flex_none().items_center().justify_center().size(size)
            .children(face).into_any_element()
    }

    /// A session's row, opening its conversation (on its computer).
    fn session_row(&self, bars: &WorkBars, session: &SessionRow, active: bool, cx: &Context<Self>) -> AnyElement {
        let c = &cx.theme().colors;
        let avatar = self.avatar(bars, session, "row", cx);
        let id = session.id.clone();
        let stop = id.clone();
        let computer = session.computer.clone();
        let local = computer.is_none();
        // (Working and waiting say nothing on its row: its ring and its dot do, and the title how
        // many. How one ended badly still says so.)
        let status = match session.state {
            WorkState::Failed => Some(("Failed", c.danger)),
            WorkState::Stopped => Some(("Stopped", c.text_faint)),
            _ => None,
        };
        let mut row = TextRow::truncated(format!("activity-session-{id}"), session.title.clone())
            .debug_selector(format!("activity-session-{id}"))
            .leading(avatar);
        if session.state == WorkState::Asking {
            let selector = format!("activity-session-asking-{id}");
            row = row.trailing(div().debug_selector(move || selector).child(status_dot(c.warning)));
        }
        if let Some((status, color)) = status {
            row = row.trailing(div().debug_selector(move || format!("activity-session-status-{status}")).text_ui(TypeSize::Caption).text_color(color).child(status));
        }
        let hover = c.hover;
        let pointed = self.pointed.as_deref() == Some(id.as_str());
        let hovered = id.clone();
        // (One hover background for the row and its stop.)
        let line = format!("activity-session-{id}-hover");
        div().id(SharedString::from(line.clone())).debug_selector(move || line).w_full().min_w_0().h(px(30.)).flex().items_center().rounded(radius::NAV).hover(move |d| d.bg(hover)).when(pointed, |d| d.bg(hover))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                let was = this.pointed.clone();
                if *on {
                    this.pointed = Some(hovered.clone());
                } else if this.pointed.as_deref() == Some(hovered.as_str()) {
                    this.pointed = None;
                }
                if this.pointed != was {
                    cx.notify();
                }
            }))
            .child(
                unlit_row(row, cx)
                .flex_1()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.activity.update(cx, |bars, cx| bars.open(&id, computer.as_deref(), window, cx)).ok();
                })),
            )
            // (Its stop is at the row's end while you point at the row, its title giving way; there's
            // none otherwise, so the rows' details end on one line.)
            .children((active && local && pointed).then(|| {
                let selector = format!("activity-session-stop-{stop}");
                div().debug_selector(move || selector).flex().flex_none().items_center().pr(space::S1)
                    .child(
                        Button::icon_only(SharedString::from(format!("activity-stop-{stop}")), IconName::Stop, "Stop session").ghost().quiet()
                        .size(ButtonSize::Small).disabled(bars.stopping_all || bars.stopping.contains(&stop))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.activity.update(cx, |bars, cx| bars.stop_session(&stop, cx)).ok();
                        })),
                    )
            }))
            .into_any_element()
    }

    /// Shows `arrival` in the conversation's side panel.
    fn open_in_panel(&self, arrival: crate::panel::Arrival, window: &mut Window, cx: &mut App) {
        let opener = self.activity.upgrade().and_then(|bars| bars.read(cx).panel.clone());
        if let Some(opener) = opener {
            opener(arrival, window, cx);
        }
    }

    /// The sessions at work for it (those it started, a bot's), each opening its conversation, and
    /// a bot's finished ones behind a row of their own. Its subagents are counted apart.
    fn sessions(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let sessions = &bars.active_rows;
        let recent = &bars.recent_rows;
        if sessions.is_empty() && recent.is_empty() { return None; }
        let c = cx.theme().colors.clone();
        let can_stop = bars.bot.is_some() && !sessions.is_empty();

        // ("1 waiting for you · 3 working", said once here and on no row: what waits on you first,
        // in the attention colour, and its row an attention dot.)
        let heading = bars.activity().map(Activity::heading).unwrap_or_default();
        let meta = (!sessions.is_empty()).then(|| self.counts_meta("activity-sessions-words", &heading, cx));
        let stop_all = can_stop.then(|| {
            Button::new("activity-stop-all", "Stop All")
                .ghost()
                .quiet()
                .size(ButtonSize::Small)
                .loading(bars.stopping_all)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.activity.update(cx, |bars, cx| bars.stop_all(cx)).ok();
                }))
                .into_any_element()
        });

        let finished_disclosure = (!recent.is_empty()).then(|| {
            let failed = recent.iter().filter(|s| s.state == WorkState::Failed && !s.acknowledged).count();
            let count = recent.len() - failed;
            let label = format!("{count} finished");
            let hover = c.hover;
            div()
                .id("activity-finished-sessions")
                .debug_selector(|| "activity-finished-sessions".into())
                .h(px(30.))
                .px(ROW_SIDE)
                .rounded(radius::NAV)
                .tab_index(0)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .focus_visible(|d| d.bg(hover).border_1().border_color(c.accent))
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S2)
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .child(
                            div()
                                .debug_selector(|| "activity-finished-icon-check".into())
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(20.))
                                .child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.text_faint)),
                        )
                        .child(div().truncate().text_ui(TypeSize::Small).text_color(c.text_faint).child(label)),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when(failed > 0, |d| {
                            d.child(div().debug_selector(|| "activity-unread-failures".into()).text_ui(TypeSize::Caption).text_color(c.danger).child(format!("{failed} failed")))
                        })
                        .child(kuvo_ui::OpensMark::new().small()),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.show_finished_sessions(window, cx)))
                .into_any_element()
        });

        let mut body: Vec<AnyElement> = sessions.iter().take(INLINE_ROWS).map(|session| self.session_row(bars, session, true, cx)).collect();
        body.extend(self.show_all_row(Listed::Sessions, sessions.len(), cx));
        body.extend(finished_disclosure);
        Some(self.section(bars, Section::Sessions, meta, stop_all, body, cx))
    }

    /// What its agent runs now, in the foreground or left running (the box lists both): how many
    /// in its heading, the first few, and all of them behind "Show all".
    fn processes(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let commands = &bars.background.commands;
        if commands.is_empty() { return None; }
        let c = cx.theme().colors.clone();
        let now = bars.now.unwrap_or_else(crate::time::now_ms);
        let count = commands.len();
        let meta = div().debug_selector(move || format!("activity-processes-count-{count}")).text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("{count} running")).into_any_element();
        let mut rows: Vec<AnyElement> = commands.iter().take(INLINE_ROWS).map(|command| self.process_row(bars, command, now, cx)).collect();
        rows.extend(self.show_all_row(Listed::Processes, count, cx));
        rows.extend(self.grok_hint(bars, cx));
        Some(self.section(bars, Section::Processes, Some(meta), None, rows, cx))
    }

    fn grok_hint(&self, bars: &WorkBars, cx: &App) -> Option<AnyElement> {
        bars.background.commands.iter().any(|command| command.grok_task.is_some()).then(|| {
            div().debug_selector(|| "activity-grok-hint".into()).px(ROW_SIDE)
                .text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_faint)
                .child("Ask Grok to stop a task by its ID.").into_any_element()
        })
    }

    /// A command's row, its middle giving way (its end tells it from the others), opening its
    /// output as it prints in its own tab in the side panel.
    fn process_row(&self, bars: &WorkBars, command: &kuvo_box::background::Command, now: f64, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = command.id.clone();
        let line = match &command.grok_task {
            Some(task) => format!("Grok task {task}"),
            None => command.command.lines().next().unwrap_or("").to_owned(),
        };
        let mut row = TextRow::truncated(format!("activity-process-{id}"), line.clone())
            .debug_selector(format!("activity-process-{id}"))
            .mono(true)
            .body(command_words(&line))
            .leading(slot(Icon::new(IconName::Terminal).size(IconSize::Nav).color(c.icon)));
        if let Some(uptime) = Some(crate::time::relative(command.started, now, crate::time::Direction::Past).short).filter(|uptime| !uptime.is_empty()) {
            row = row.trailing(div().text_mono(TypeSize::Caption).text_color(c.text_faint).child(uptime));
        }
        if command.grok_task.is_some() {
            return unlit_row(row, cx).into_any_element();
        }
        let (session, opened) = (bars.session.clone(), command.clone());
        popover_row(row, cx).on_click(cx.listener(move |this, _, window, cx| {
            let arrival = crate::panel::Arrival::Process { session: session.clone(), command: opened.clone() };
            this.open_in_panel(arrival, window, cx);
        })).into_any_element()
    }

    /// How many rows `listed` has (none: the card shows its sections again).
    fn listed_count(&self, listed: Listed, bars: &WorkBars) -> usize {
        match listed {
            Listed::Sessions => bars.active_rows.len(),
            Listed::SideChats => self.side.as_ref().map_or(0, |side| side.sides.len()),
            Listed::Processes => bars.background.commands.len(),
        }
    }

    /// All of a section's rows in a list of their own, drawn as they scroll into view: back, its
    /// title and how many.
    fn all_view(&self, listed: Listed, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let count = self.listed_count(listed, bars);
        let rows = gpui::uniform_list(SharedString::from(format!("activity-all-{}-list", listed.slug())), count, cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
            let Some(bars) = this.activity.upgrade() else { return Vec::new() };
            let bars = bars.read(cx);
            match listed {
                Listed::Sessions => bars.active_rows.get(range).unwrap_or(&[]).iter().map(|row| this.session_row(bars, row, true, cx)).collect(),
                Listed::SideChats => this.side.as_ref().and_then(|side| side.sides.get(range)).unwrap_or(&[]).iter().map(|side| this.side_chat_row(side, cx)).collect(),
                Listed::Processes => {
                    let now = bars.now.unwrap_or_else(crate::time::now_ms);
                    bars.background.commands.get(range).unwrap_or(&[]).iter().map(|command| this.process_row(bars, command, now, cx)).collect()
                }
            }
        }))
            .debug_selector(|| "activity-all-list".into())
            .w_full()
            .min_h_0()
            // (As tall as its rows, the card giving way to the column's height: it scrolls within.)
            .h(ROW_HEIGHT * count as f32)
            .flex_shrink(1.);
        let selector = format!("activity-all-{}", listed.slug());
        div()
            .debug_selector(move || selector)
            .w_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .flex_shrink(1.)
            .gap(space::S2)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S1)
                    .child(
                        Button::icon_only("activity-all-back", IconName::ChevronLeft, "Back to Activity")
                            .ghost()
                            .size(ButtonSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.drilldown = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(listed.title()))
                    .child(div().debug_selector(move || format!("activity-all-count-{count}")).text_ui(TypeSize::Caption).text_color(c.text_faint).child(count.to_string())),
            )
            .child(div().flex().flex_col().min_h_0().flex_shrink(1.).child(kuvo_ui::Divider::popover().mb(space::S1_5)).child(rows))
            .when(listed == Listed::Processes, |d| d.children(self.grok_hint(bars, cx)))
            .into_any_element()
    }

    fn preview(&self, name: &str, preview: &Preview, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div().w_full().min_w_0().flex().flex_col().debug_selector(|| "activity-output-preview".into())
            .child(div().w_full().min_w_0().flex().items_center().gap(space::S2).px(ROW_SIDE)
                .child(Button::icon_only("activity-preview-back", IconName::ChevronLeft, "Back to Activity").ghost().size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.preview = None;
                        this.reading = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })))
                .child(div().flex_1().min_w_0().truncate().child(name.to_owned())))
            // (The popover scrolls as one: the preview has no scroll of its own.)
            .child(kuvo_ui::Divider::popover())
            .child(div().id("activity-preview-body").p(space::S2)
                .child(match preview {
                    Preview::Text(text) => crate::panel::files::text_preview(name, text, text.lines().count(), cx),
                    Preview::CurrentFile(text) => div().flex().flex_col().gap(space::S2)
                        .child(div().debug_selector(|| "activity-current-file".into()).text_color(c.text_muted).child("Current file"))
                        .child(crate::panel::files::text_preview(name, text, text.lines().count(), cx)).into_any_element(),
                    Preview::Loading => kuvo_ui::LoadingLabel::new("activity-preview-reading", "Reading…").compact().into_any_element(),
                    Preview::Message(why) => kuvo_ui::Empty::new("activity-preview-none", why.clone()).dense().into_any_element(),
                    Preview::Failed(why) => kuvo_ui::CouldntLoad::new("activity-preview-failed", why.clone()).dense().into_any_element(),
                }))
            .into_any_element()
    }
}

impl ActivityCard {
    /// What the card shows: the sections chosen, or a row opened in it, or Customize.
    fn content(&self, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        if let Some((name, preview)) = &self.preview {
            self.preview(name, preview, cx)
        } else if self.customizing {
            self.customize_view(cx)
        } else if let Some(drilldown) = self.drilldown.filter(|drilldown| !matches!(drilldown, Drilldown::All(listed) if self.listed_count(*listed, bars) == 0)) {
            match drilldown {
                Drilldown::Outputs(kind) => self.all_outputs_view(kind, cx),
                Drilldown::FinishedSessions => self.finished_sessions_view(bars, cx),
                Drilldown::All(listed) => self.all_view(listed, bars, cx),
            }
        } else if !self.loaded(bars, cx) {
            // Nothing drawn until every section has what its box said, so none jumps as it arrives.
            div()
                .debug_selector(|| "activity-loading".into())
                .h(px(72.))
                .flex()
                .items_center()
                .justify_center()
                .child(kuvo_ui::small::LoadingLabel::new("activity-loading-label", "Loading…"))
                .into_any_element()
        } else {
            let wake_label = bars.wake_label();
            // (Any conversation's, a bot's or not: shown once its box lists one, or says one is due.)
            let wake = self.wake_schedule.clone().filter(|schedule| wake_label.is_some() || schedule.read(cx).has_any()).map(|schedule| {
                let counts = schedule.read(cx).total().map(|total| total.to_string());
                let header_right = wake_label
                    .as_ref()
                    .filter(|l| l.starts_with("Waking") || l.contains("paused") || l.contains("due"))
                    .cloned()
                    .or(counts)
                    .or(wake_label.clone());
                let meta = header_right.map(|right| {
                    let is_status = wake_label.is_some();
                    div()
                        .when(is_status, |d| d.debug_selector(|| "activity-wake-status".into()))
                        .text_ui(TypeSize::Caption)
                        .text_color(c.text_faint)
                        .child(right)
                        .into_any_element()
                });
                self.section(bars, Section::WakeUps, meta, None, vec![schedule.into_any_element()], cx)
            });

            // As Codex orders its: how full it is, what's scheduled, what it made, who works for it,
            // then the rest; only those chosen.
            let shows = |section| self.shows(section, cx);
            let sections: Vec<AnyElement> = [
                self.context_strip(bars, cx).filter(|_| shows(Section::Context)),
                wake,
                self.outputs(bars, cx).filter(|_| shows(Section::Outputs)),
                self.pictures(bars, cx).filter(|_| shows(Section::Pictures)),
                self.sessions(bars, cx).filter(|_| shows(Section::Sessions)),
                self.subagents(bars, cx).filter(|_| shows(Section::Subagents)),
                self.side_chats(bars, cx).filter(|_| shows(Section::SideChats)),
                self.processes(bars, cx).filter(|_| shows(Section::Processes)),
            ]
            .into_iter()
            .flatten()
            .collect();

            // One calm note when there's nothing at all, never headings over nothing.
            let empty_note = sections.is_empty().then(|| {
                div().py(space::S3).child(
                    kuvo_ui::Empty::new("activity-empty", "Nothing Here Yet")
                        .then("What it makes, the sessions and subagents it starts and what it runs show here.")
                        .quiet(),
                )
            });

            let mut list = div().flex().flex_col()
                .children(empty_note);

            // (Hairlines between sections, in the stronger border: the plain one doesn't show on
            // the card in dark.)
            for (index, section) in sections.into_iter().enumerate() {
                list = list.when(index > 0, |d| d.child(kuvo_ui::Divider::popover().selector(format!("activity-divider-{index}")))).child(div().pt(px(10.)).pb(space::S2).child(section));
            }

            list.children(bars.failure.clone().map(|why| div().px(ROW_SIDE).pb(space::S2).child(kuvo_ui::Notice::said("work-bars-failure", kuvo_ui::Tone::Warning, why))))
                .child(kuvo_ui::Divider::popover().selector("activity-customize-divider"))
                .child(div().py(space::S1).child(self.customize_row(cx)))
                .into_any_element()
        }
    }

    /// The pictures its conversation shows, the latest first, each opening the image viewer
    /// among them all; none: no section.
    fn pictures(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        let view = bars.conversation.clone()?;
        let pictures = view.upgrade()?.read(cx).activity_pictures();
        if pictures.is_empty() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let more = pictures.len().saturating_sub(PICTURES_SHOWN);
        let tiles = pictures.iter().rev().take(PICTURES_SHOWN).map(|picture| {
            let (id, name) = (picture.id.clone(), picture.name.clone().unwrap_or_else(|| "Picture".into()));
            let view = view.clone();
            tile(format!("activity-picture-{}", picture.id), picture.thumb.clone(), cx)
                .tooltip(move |_, cx| Tooltip::new(name.clone()).build(cx))
                .on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| view.open_picture(&id, window, cx)).ok();
                })
        });
        let count = div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(pictures.len().to_string()).into_any_element();
        let body = div()
            .debug_selector(|| "activity-pictures-strip".into())
            .flex()
            .flex_wrap()
            .gap(space::S1_5)
            .px(ROW_SIDE)
            .pt(space::S1)
            .pb(space::S1_5)
            .children(tiles)
            .children((more > 0).then(|| more_tile(format!("activity-pictures-more-{more}"), format!("+{more}"), cx)))
            .into_any_element();
        Some(self.section(bars, Section::Pictures, Some(count), None, vec![body], cx))
    }

    /// The card's last row: Customize, which shows a switch a section in its place.
    fn customize_row(&self, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let hover = c.hover;
        div()
            .id("activity-customize")
            .debug_selector(|| "activity-customize".into())
            .h(px(30.))
            .px(ROW_SIDE)
            .flex()
            .items_center()
            .gap(space::S2)
            .rounded(radius::NAV)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |d| d.bg(hover))
            .focus_visible(move |d| d.bg(hover).border_1().border_color(c.accent))
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(slot(Icon::new(IconName::Sliders).size(IconSize::Nav).color(c.text_faint)))
            .child("Customize")
            .on_click(cx.listener(|this, _, window, cx| {
                this.customizing = true;
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Customize: each section with its switch, kept by this computer's box (Settings ›
    /// Conversations has the same switches).
    fn customize_view(&self, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let sections = self.sections.read(cx);
        let rows = Section::ALL.into_iter().map(|section| {
            let on = sections.shows(section, cx);
            let model = self.sections.downgrade();
            let selector = format!("activity-customize-{}", section.id());
            div()
                .debug_selector(move || selector)
                .h(px(30.))
                .px(ROW_SIDE)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S2)
                .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(section.title()))
                .child(kuvo_ui::small::Switch::new(SharedString::from(format!("activity-switch-{}", section.id())), on)
                    .on_change(move |on, _, cx| { model.update(cx, |sections, cx| sections.set(section, on, cx)).ok(); }))
        });
        let note = (!sections.kept()).then(|| {
            div().debug_selector(|| "activity-customize-unkept".into()).px(ROW_SIDE).pt(space::S1).text_ui(TypeSize::Caption).text_color(c.text_muted)
                .child("Kuvo on this computer doesn’t keep this yet: it holds until the app quits.")
        });
        div()
            .debug_selector(|| "activity-customize-view".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(div().flex().items_center().gap(space::S2).px(space::S1).pb(space::S1)
                .child(Button::icon_only("activity-customize-back", IconName::ChevronLeft, "Back to Activity").ghost().size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.customizing = false;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Customize")))
            .children(rows)
            .children(note)
            .children(sections.failure.clone().map(|why| div().px(ROW_SIDE).pt(space::S1).child(kuvo_ui::Notice::said("activity-customize-failure", kuvo_ui::Tone::Warning, why))))
            .into_any_element()
    }
}

impl ActivityCard {
    /// The Activity it draws.
    pub fn bars(&self) -> Option<Entity<WorkBars>> {
        self.activity.upgrade()
    }
}

impl Render for ActivityCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(activity) = self.activity.upgrade() else { return div().into_any_element() };
        let bars = activity.read(cx);
        let c = cx.theme().colors.clone();
        let content = self.content(bars, cx);
        // (A list of all of a section's rows scrolls within; the card gives way to the column.)
        let listing = matches!(self.drilldown, Some(Drilldown::All(listed)) if self.listed_count(listed, bars) > 0) && self.preview.is_none() && !self.customizing;
        let measured = self.card_width.clone();
        // (One floating card at the top of its column, as tall as what it holds and scrolling
        // within past the column's height; nothing closes it but its button.)
        div()
            .id("conversation-activity-popover")
            .debug_selector(|| "conversation-activity-popover".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && (this.preview.is_some() || this.customizing || this.drilldown.is_some()) {
                    this.back(cx);
                    cx.stop_propagation();
                }
            }))
            .tab_group()
            .w_full()
            .flex_none()
            .max_h_full()
            .overflow_y_scroll()
            .px(space::S1_5)
            .py(space::S1)
            .popover_surface(cx)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .when(listing, |d| d.flex().flex_col())
            // (How wide it's drawn: its headings' words for its width, drawn again as it changes.)
            .child(gpui::canvas(
                move |bounds, window, cx| {
                    // (Drawn again once this frame's drawn: a refresh while it's drawn does nothing.)
                    if measured.replace(bounds.size.width) != bounds.size.width {
                        window.defer(cx, |window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            )
            // (No taller than a line, set where the content starts: a scrolling box counts what's in
            // it plus its own padding, so a measure as big as the card would make it scroll by
            // that padding even with every row showing.)
            .absolute().top(space::S1).left_0().w_full().h_0())
            .child(content)
            .into_any_element()
    }
}

/// "412k of 1M", or "412k used" where its box doesn't know the model's window.
fn context_words(context: &ContextSize) -> String {
    match context.window {
        Some(window) => format!("{} of {}", short_tokens(context.used), short_tokens(window)),
        None => format!("{} used", short_tokens(context.used)),
    }
}

/// Near (or past) where it's summarized by itself.
pub(crate) fn context_near(context: &ContextSize) -> bool {
    context.summarize_at.is_some_and(|at| context.used as f64 >= at as f64 * NEAR_SUMMARY)
}

/// A slim bar of used against the window, with a tick at the summarize point; none without a window.
fn context_bar(context: &ContextSize, cx: &App) -> Option<AnyElement> {
    let window = context.window.filter(|window| *window > 0)? as f32;
    let c = &cx.theme().colors;
    let near = context_near(context);
    // (From 0: nothing used yet draws no sliver.)
    let fill = if context.used == 0 { 0. } else { (context.used as f32 / window).clamp(0.015, 1.) };
    let tick = context.summarize_at.map(|at| at as f32 / window).filter(|tick| *tick > 0. && *tick < 1.);
    Some(
        kuvo_ui::Meter::new(fill)
            .selector("activity-context-bar")
            .thin()
            .color(if near { c.warning } else { c.text_muted })
            .tick(tick, if near { c.warning } else { c.border_strong })
            .into_any_element(),
    )
}

/// A row's icon in a slot as wide as an agent's mark with its ring, so every row's name starts
/// on one line.
fn slot(icon: impl IntoElement) -> gpui::Div {
    div().flex().flex_none().items_center().justify_center().size(px(20.)).child(icon)
}

fn popover_row(row: TextRow, cx: &App) -> gpui::Stateful<gpui::Div> {
    let hover = cx.theme().colors.hover;
    unlit_row(row, cx).hover(move |d| d.bg(hover))
}

/// A row of the card without a hover of its own: what holds it has one.
fn unlit_row(row: TextRow, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    row.into_div(cx)
        .flex_none()
        .h(px(30.))
        .px(ROW_SIDE)
        .rounded(radius::NAV)
        .tab_index(0)
        .cursor_pointer()
        .focus_visible(|d| d.bg(c.hover).border_1().border_color(c.accent))
}

/// A command cut in its middle: its program whole, then as much of its end as fits ("npx
/// …features/signup/**/*.test.tsx"), where commands left running tell themselves apart.
fn command_words(line: &str) -> gpui::Div {
    let line = line.trim();
    let (program, rest) = line.split_once(' ').map_or((line, ""), |(program, rest)| (program, rest));
    div().w_full().min_w_0().flex().overflow_hidden().whitespace_nowrap()
        .child(div().flex_none().child(program.to_owned()))
        .children((!rest.is_empty()).then(|| div().min_w_0().overflow_hidden().text_ellipsis_start().child(format!(" {rest}"))))
}

/// A picture's small tile, as D1 draws them: its small copy, or an image mark until it's read.
fn tile(selector: String, thumb: Option<std::sync::Arc<gpui::Image>>, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    let look = match thumb {
        Some(image) => kuvo_ui::picture(image, cx).size_full().rounded(radius::SMALL - px(1.)).object_fit(gpui::ObjectFit::Cover).into_any_element(),
        None => div().size_full().bg(c.sunken).flex().items_center().justify_center()
            .child(Icon::new(IconName::Image).size(IconSize::Nav).color(c.icon)).into_any_element(),
    };
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex_none()
        .w(px(TILE.0))
        .h(px(TILE.1))
        .rounded(radius::SMALL)
        .overflow_hidden()
        .border_1()
        .border_color(c.border)
        .cursor_pointer()
        .tab_index(0)
        .child(look)
}

/// How many more there are than the tiles shown, in a tile of the same size: outlined, no fill.
fn more_tile(selector: impl Into<String>, words: String, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    let selector = selector.into();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex_none()
        .w(px(TILE.0))
        .h(px(TILE.1))
        .rounded(radius::SMALL)
        .border_1()
        .border_color(c.border_strong)
        .flex()
        .items_center()
        .justify_center()
        .text_ui(TypeSize::Caption)
        .text_color(c.text_muted)
        .child(words)
}

/// A one-size segmented control: every choice as wide and as tall as the others, picked or not
/// (the picked one lifted on the track); each `(selector, label, count, value)`.
fn segmented<T: Copy + PartialEq + 'static>(
    choices: Vec<(String, &'static str, Option<usize>, T)>,
    picked: T,
    pick: impl Fn(&mut ActivityCard, T, &mut Window, &mut Context<ActivityCard>) + Clone + 'static,
    cx: &Context<ActivityCard>,
) -> AnyElement {
    kuvo_ui::Segmented::new("activity-segmented")
        .small()
        .full_width()
        .segments(choices.into_iter().map(|(selector, label, count, value)| {
            let pick = pick.clone();
            let segment = kuvo_ui::Segment::new(label).id(selector).selected(value == picked);
            let segment = match count {
                Some(count) => segment.detail(count.to_string()),
                None => segment,
            };
            segment.on_click(cx.listener(move |this, _, window, cx| pick(this, value, window, cx)))
        }))
        .into_any_element()
}
