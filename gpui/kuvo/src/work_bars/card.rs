//! The card in the Activity column: what it follows, what it holds in place while it's open, and
//! which of its views shows (its lines, a list, a file, Customize).

use super::held::{Held, Now, PICTURES};
use super::*;

#[cfg(feature = "stand-in")]
impl ActivityCard {
    /// Customize showing in it.
    pub fn customize(&mut self, cx: &mut Context<Self>) {
        self.customizing = true;
        cx.notify();
    }

    /// Drawn as if `row` (its selector) was pointed at.
    pub fn point_at(&mut self, row: &str, cx: &mut Context<Self>) {
        self.posed = Some(row.to_owned());
        cx.notify();
    }

    /// Held loading, as it shows until what runs has been read.
    pub fn hold_loading(&mut self, cx: &mut Context<Self>) {
        self.held_loading = true;
        cx.notify();
    }

    /// Drawn as if its wake-ups were still being read.
    pub fn hold_wakes(&mut self, cx: &mut Context<Self>) {
        self.wakes = Heard::Not;
        self.held = Held::default();
        cx.notify();
    }

    /// Edit the number in place for the Activity screenshot.
    pub fn edit_summary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activity.update(cx, |bars, cx| bars.edit_summary(window, cx)).ok();
    }

    /// The summarize point being dragged to `at` tokens.
    pub fn drag_summary(&mut self, at: u64, cx: &mut Context<Self>) {
        self.activity.update(cx, |bars, cx| {
            bars.drag_summary = Some(at);
            cx.notify();
        }).ok();
    }

    /// The list `section`'s line opens.
    pub fn show_list(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.open_list(section, window, cx);
    }

    /// Everything read of the list open shown, scrolled to its end, `query` typed in its search.
    pub fn show_end(&mut self, query: &str, cx: &mut Context<Self>) {
        if !query.is_empty() {
            self.search.update(cx, |field, cx| field.set_text(query.to_owned(), cx));
        }
        self.since_whole = true;
        self.shown_most = self.activity.upgrade().map_or(0, |bars| bars.read(cx).recent_rows.len());
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Its older sessions being read, held so.
    pub fn hold_older(&mut self, cx: &mut Context<Self>) {
        self.activity.update(cx, |bars, _| {
            bars.older.begin(&bars.background.finished);
        }).ok();
        cx.notify();
    }

    /// Its wake-ups' list asking whether to cancel one, or to allow one that waits.
    pub fn ask_to_cancel(&mut self, cancel: Cancel, cx: &mut Context<Self>) {
        self.asking = Some(Asked::Cancel(cancel));
        cx.notify();
    }

    pub fn ask_to_allow(&mut self, letters: &str, cx: &mut Context<Self>) {
        self.asking = Some(Asked::Allow(letters.to_owned()));
        cx.notify();
    }
}

/// What the wake-ups' list asks about one of them.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Asked {
    Cancel(Cancel),
    /// Whether the check of the watch with these letters may run.
    Allow(String),
}

/// How many of what ended, of the files and of the pictures a list shows at first, and how many
/// more Show Older brings.
pub(super) const LIST_FIRST: usize = 8;
pub(super) const GRID_FIRST: usize = 12;
const LIST_MORE: usize = 20;
/// How long the card waits for every section before it draws those that answered: long enough that
/// nothing jumps where all answer, and no more where one is slow.
const WAITS: std::time::Duration = std::time::Duration::from_secs(1);

type Feed<T> = (Follow<Followed<T>>, Task<()>);
type ApplySection = Box<dyn FnOnce(&mut ActivityCard, &mut Context<ActivityCard>)>;

/// A conversation's Activity, drawn in its column beside the conversation.
pub struct ActivityCard {
    /// Its conversation's box, the conversation, and whether it follows the box (else it reads
    /// at once: tests and shots).
    pub(super) client: BoxClient,
    pub(super) session: String,
    live: bool,
    pub(super) activity: WeakEntity<WorkBars>,
    pub(super) focus: FocusHandle,
    /// The section whose list shows in the lines' place.
    pub(super) listing: Option<Section>,
    /// How many of what the list may cut short it shows: ended sessions, files, pictures.
    pub(super) shown_most: usize,
    /// All that ended since you last looked at the bot shows, not only the first of many.
    pub(super) since_whole: bool,
    /// What it scrolls, and the ended sessions its list draws of thousands.
    pub(super) scroll: gpui::ScrollHandle,
    pub(super) since_rows: kuvo_ui::long_list::LongList,
    pub(super) ended_rows: kuvo_ui::long_list::LongList,
    pub(super) search: Entity<TextField>,
    _search: Subscription,
    /// What it made, and its pictures by themselves where its box lists those apart.
    pub(super) outputs: Heard<Outputs>,
    pub(super) output_pictures: Option<Outputs>,
    pub(super) thumbnails: HashMap<String, (Version, Option<std::sync::Arc<gpui::Image>>)>,
    thumb_requests: Vec<(String, Version)>,
    reading_thumbs: Vec<Task<()>>,
    preview: Option<(String, Preview)>,
    reading: Option<Task<()>>,
    pub(super) more: Option<Task<()>>,
    loaded_pages: usize,
    picture_pages: usize,
    pub(super) picture_more: Option<Task<()>>,
    _outputs: Option<Feed<Outputs>>,
    _output_pictures: Option<Feed<Outputs>>,
    pub(super) wakes: Heard<Schedule>,
    _wakes: Option<Feed<Schedule>>,
    /// What its wake-ups' list asks, what's being done of that, and why the last of it failed.
    pub(super) asking: Option<Asked>,
    pub(super) doing: Option<Asked>,
    pub(super) not_done: Option<String>,
    pub(super) side: Heard<SideChats>,
    _side: Option<Feed<SideChats>>,
    pub(super) subagents: Heard<Subagents>,
    _subagents: Option<Feed<Subagents>>,
    // At most the newest answer for each visible section, for one return.
    pending: HashMap<Section, ApplySection>,
    _activity_subscription: Subscription,
    /// Which sections it shows, as this computer's box keeps them.
    sections: Entity<Sections>,
    _sections: Subscription,
    /// Customize shows in its place: a switch a section.
    customizing: bool,
    /// Its tab isn't on screen: it follows nothing meanwhile.
    hide: Option<Task<()>>,
    paused: bool,
    /// What it keeps in place while it's open, and each session's row as last heard (one its box
    /// says nothing of any more is still drawn).
    pub(super) held: Held,
    pub(super) held_rows: HashMap<String, SessionRow>,
    /// The pointer is on it.
    hovered: bool,
    /// It has waited [`WAITS`] for its sections.
    waited: bool,
    _waits: Option<Task<()>>,
    /// How wide it was drawn, for the words that fit it.
    width: Rc<std::cell::Cell<Pixels>>,
    /// The row drawn as pointed at (shots).
    pub(super) posed: Option<String>,
    /// Held loading, to show how it looks (shots).
    #[cfg(feature = "stand-in")]
    held_loading: bool,
}

impl Focusable for ActivityCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Follows one of the card's feeds, each update taken by `take`.
fn follow<T: Send + 'static>(section: Section, follow: Follow<Followed<T>>, cx: &mut Context<ActivityCard>, take: fn(&mut ActivityCard, Followed<T>, &mut Context<ActivityCard>)) -> Option<Feed<T>> {
    let updates = follow.updates().clone();
    let task = cx.spawn(async move |this, cx| {
        while let Ok(update) = updates.recv().await {
            let taken = this.update(cx, |this, cx| {
                let holding = this.activity.update(cx, |bars, cx| {
                    let Some(pending) = &mut bars.resuming else { return false };
                    pending.waiting.remove(&section);
                    pending.failed |= matches!(update, Followed::Failed(_));
                    cx.notify();
                    true
                }).unwrap_or(false);
                if holding {
                    this.pending.insert(section, Box::new(move |this, cx| take(this, update, cx)));
                } else {
                    take(this, update, cx);
                    cx.notify();
                }
            });
            if taken.is_err() {
                return;
            }
        }
        let _ = this.update(cx, |card, cx| card.activity.update(cx, |bars, cx| bars.feed_ended(cx)));
    });
    Some((follow, task))
}

/// One read, as a followed feed would say it (tests and shots).
fn once<T>(read: kuvo_box::Result<T>) -> Followed<T> {
    read.map_or_else(Followed::Failed, Followed::Now)
}

impl ActivityCard {
    pub(super) fn new(activity: &Entity<WorkBars>, cx: &mut Context<Self>) -> Self {
        let bars = activity.read(cx);
        let (client, nearest, session, live) = (bars.client.clone(), bars.nearest.clone(), bars.session.clone(), bars.live);
        let sections = cx.new(|cx| Sections::new(nearest, live, cx));
        let search = cx.new(|cx| TextField::new(cx).in_frame());
        let search_sub = cx.subscribe(&search, |this: &mut ActivityCard, field, event: &TextFieldEvent, cx| {
            // (Emptied as another list opens too, which shows as many as it does.)
            if matches!(event, TextFieldEvent::Changed) && this.listing == Some(Section::Sessions) {
                let words = field.read(cx).text().trim().to_lowercase();
                let words_none = words.is_empty();
                if this.activity.update(cx, |bars, cx| bars.seek(words, cx)).unwrap_or(false) {
                    this.shown_most = if words_none { 0 } else { LIST_FIRST };
                }
                cx.notify();
            }
        });
        let mut card = Self {
            client,
            session,
            live,
            activity: activity.downgrade(),
            focus: cx.focus_handle(),
            listing: None,
            shown_most: 0,
            since_whole: false,
            scroll: gpui::ScrollHandle::new(),
            ended_rows: Default::default(),
            since_rows: Default::default(),
            search,
            _search: search_sub,
            outputs: Heard::Not,
            output_pictures: None,
            thumbnails: HashMap::new(),
            thumb_requests: Vec::new(),
            reading_thumbs: Vec::new(),
            preview: None,
            reading: None,
            more: None,
            loaded_pages: 1,
            picture_pages: 1,
            picture_more: None,
            _outputs: None,
            _output_pictures: None,
            wakes: Heard::Not,
            _wakes: None,
            asking: None,
            doing: None,
            not_done: None,
            side: Heard::Not,
            _side: None,
            subagents: Heard::Not,
            _subagents: None,
            pending: HashMap::new(),
            _activity_subscription: cx.observe(activity, |this: &mut ActivityCard, bars, cx| {
                if bars.read(cx).resuming.is_none() {
                    for apply in std::mem::take(&mut this.pending).into_values() {
                        apply(this, cx);
                    }
                }
                // (Kept for its conversation while another's shows: it draws nothing meanwhile.)
                if !this.paused {
                    this.read_wanted(cx);
                    cx.notify();
                }
            }),
            // (A section shown starts what it follows, its context read; one hidden stops.)
            _sections: cx.observe(&sections, |this: &mut ActivityCard, _, cx| {
                this.follow_shown(cx);
                let context = this.shows(Section::Context, cx);
                this.activity.clone().update(cx, |bars, cx| {
                    if let Some(read) = &mut bars.resuming {
                        for (section, active) in this.feeds() {
                            if !active {
                                read.waiting.remove(&section);
                                this.pending.remove(&section);
                            }
                        }
                        if !context { read.waiting.remove(&Section::Context); }
                        cx.notify();
                    }
                    if context && !bars.context_heard { bars.read_context(cx) }
                }).ok();
                cx.notify();
            }),
            sections,
            customizing: false,
            hide: None,
            paused: false,
            held: Held::default(),
            held_rows: HashMap::new(),
            hovered: false,
            waited: false,
            _waits: None,
            width: Default::default(),
            posed: None,
            #[cfg(feature = "stand-in")]
            held_loading: false,
        };
        card.start_waiting(cx);
        card.follow_shown(cx);
        card
    }

    /// Follows what each section shown needs, and stops following what a hidden one did: a
    /// hidden section starts nothing, and showing it starts it (live; else it's read at once).
    fn follow_shown(&mut self, cx: &mut Context<Self>) {
        if self.paused {
            return;
        }
        let (client, session, live) = (self.client.clone(), self.session.clone(), self.live);
        // What it made: files and pictures are one list, and its pictures by themselves too where
        // its box lists those apart.
        let pictures = self.shows(Section::Pictures, cx);
        if !pictures {
            self._output_pictures = None;
        }
        if !pictures && !self.shows(Section::Outputs, cx) {
            self._outputs = None;
        } else if live && self._outputs.is_none() {
            self._outputs = follow(Section::Outputs, client.follow_session_outputs(&session), cx, Self::take_outputs);
        } else if !live && self.outputs.is_waiting() {
            self.take_outputs(once(client.session_outputs(&session, None)), cx);
        }
        if pictures && live && self._output_pictures.is_none() {
            self._output_pictures = client.follow_session_output_pictures(&session).and_then(|feed| follow(Section::Pictures, feed, cx, |this, update, cx| {
                if let Followed::Now(page) = update {
                    this.take_output_pictures(page, cx);
                }
            }));
            if self._output_pictures.is_none() {
                self.output_pictures = None;
                self.picture_pages = 1;
                self.picture_more = None;
            }
        } else if pictures && !live && self.output_pictures.is_none() {
            self.output_pictures = client.session_output_pictures(&session, None).and_then(Result::ok);
            self.read_thumbnails(cx);
        }
        // Its side chats, sessions of their own its box lists beside it.
        if !client.gate().has(kuvo_box::side_chats::SIDE_CHATS) {
            self._side = None;
            self.side = Heard::Never;
        } else if !self.shows(Section::SideChats, cx) {
            self._side = None;
        } else if live && self._side.is_none() {
            if matches!(self.side, Heard::Never) {
                self.side = Heard::Not;
            }
            self._side = follow(Section::SideChats, client.follow_side_chats(&session), cx, |this, update, _| this.side.take(update));
        } else if !live && self.side.is_waiting() {
            self.side.take(once(client.side_chats(&session)));
        }
        // Its subagents, at work and done: the list the side panel's tab reads. (Followed whatever
        // the gate says now: read while its box starts again, it says nothing yet, and they'd
        // never be followed. A box without the list turns it down, and there's no line.)
        if !self.shows(Section::Subagents, cx) {
            self._subagents = None;
        } else if live && self._subagents.is_none() {
            self._subagents = follow(Section::Subagents, client.follow_subagents(&session), cx, |this, update, _| this.subagents.take(update));
        } else if !live && self.subagents.is_waiting() {
            self.subagents.take(once(client.subagents(&session)));
        }
        // Its wake-ups and checks, whether or not it's a bot's.
        if !self.shows(Section::WakeUps, cx) {
            self._wakes = None;
        } else if live && self._wakes.is_none() {
            self._wakes = follow(Section::WakeUps, client.follow_wake_schedule(&session), cx, |this, update, _| {
                this.wakes.take(update);
                // (One that was allowed says so until its list does.)
                this.doing.take_if(|doing| matches!(doing, Asked::Allow(_)));
            });
        } else if !live && self.wakes.is_waiting() {
            self.wakes.take(once(client.wake_schedule(&session)));
        }
    }

    fn feeds(&self) -> [(Section, bool); 5] {
        [
            (Section::Outputs, self._outputs.is_some()),
            (Section::Pictures, self._output_pictures.is_some()),
            (Section::SideChats, self._side.is_some()),
            (Section::Subagents, self._subagents.is_some()),
            (Section::WakeUps, self._wakes.is_some()),
        ]
    }

    /// Whether it shows `section`, as chosen.
    pub(super) fn shows(&self, section: Section, cx: &App) -> bool {
        self.sections.read(cx).shows(section, cx)
    }

    /// Whether `section` has been read, or won't be: nothing it says later adds a line.
    fn is_read(&self, section: Section, bars: &WorkBars) -> bool {
        match section {
            Section::Sessions | Section::Processes => bars.heard(),
            Section::Subagents => !self.subagents.is_waiting(),
            Section::WakeUps => !self.wakes.is_waiting(),
            Section::Outputs | Section::Pictures => !self.outputs.is_waiting(),
            Section::SideChats => !self.side.is_waiting(),
            Section::Context => bars.context_heard || bars.context_reads == 0,
        }
    }

    /// The card waits a moment for its sections, so they show together.
    fn start_waiting(&mut self, cx: &mut Context<Self>) {
        self.waited = !self.live;
        self._waits = self.live.then(|| {
            let wait = cx.background_executor().timer(WAITS);
            cx.spawn(async move |this, cx| {
                wait.await;
                this.update(cx, |this, cx| {
                    this.waited = true;
                    cx.notify();
                }).ok();
            })
        });
    }

    /// Ready to draw its lines: what runs has been heard, and so has every section it shows, or
    /// it has waited long enough for them (one still being read says so on its line).
    fn is_ready(&self, bars: &WorkBars, cx: &App) -> bool {
        #[cfg(feature = "stand-in")]
        if self.held_loading {
            return false;
        }
        if self.held.is_open() {
            return true;
        }
        bars.heard()
            && (self.waited || self.sections.read(cx).heard() && Section::ALL.into_iter().all(|section| !self.shows(section, cx) || self.is_read(section, bars)))
    }

    /// Takes what there is now into what it holds in place.
    fn settle(&mut self, bars: &WorkBars, cx: &Context<Self>) {
        let sections = Section::ALL.into_iter().filter(|section| self.says(*section, bars, cx)).collect();
        let sessions: Vec<_> = bars.active_rows.iter().chain(bars.recent_rows.iter()).collect();
        let now = Now {
            sections,
            sessions: sessions.iter().map(|row| (row.id.clone(), row.standing())).collect(),
            pictures: self.pictures().take(PICTURES).map(|picture| picture.id.clone()).collect(),
        };
        self.held.settle(now, self.hovered);
        // (A row its box says nothing of any more keeps what it last said, as one that ended.)
        let mut rows = HashMap::new();
        for id in self.held.rows() {
            let row = sessions.iter().find(|row| row.id == *id).map(|row| (*row).clone())
                .or_else(|| self.held_rows.remove(id).map(SessionRow::gone));
            rows.extend(row.map(|row| (id.clone(), row)));
        }
        self.held_rows = rows;
    }

    /// Its pictures, the newest first: by themselves where its box lists them so, else those among
    /// everything it made.
    pub(super) fn pictures(&self) -> impl Iterator<Item = &Artifact> {
        self.picture_page().into_iter().flat_map(|page| &page.artifacts).filter(|artifact| is_picture(artifact))
    }

    /// Whether there are more of them than those read.
    pub(super) fn more_pictures(&self) -> bool {
        self.picture_page().is_some_and(|page| page.next.is_some())
    }

    /// How many pictures its box counts; those read where they're all there are; else unknown.
    pub(super) fn picture_count(&self) -> Option<usize> {
        let counted = match &self.output_pictures {
            Some(page) => page.image_total.or(page.total),
            None => self.outputs.now().and_then(|page| page.image_total),
        };
        counted.or_else(|| (self.picture_page().is_some() && !self.more_pictures()).then(|| self.pictures().count()))
    }

    /// The files it made, the newest first: everything that's no picture.
    pub(super) fn files(&self) -> impl Iterator<Item = &Artifact> {
        self.outputs.now().into_iter().flat_map(|page| &page.artifacts).filter(|artifact| !is_picture(artifact))
    }

    /// Whether there may be more of them than those read.
    pub(super) fn more_files(&self) -> bool {
        self.outputs.now().is_some_and(|page| page.next.is_some())
    }

    /// How many files its box counts, as [`Self::picture_count`].
    pub(super) fn file_count(&self) -> Option<usize> {
        let page = self.outputs.now()?;
        page.total.zip(page.image_total).map(|(all, pictures)| all.saturating_sub(pictures)).or_else(|| page.next.is_none().then(|| self.files().count()))
    }

    fn picture_page(&self) -> Option<&Outputs> {
        self.output_pictures.as_ref().or(self.outputs.now())
    }

    /// The pictures whose small copies are drawn: the list's, or the card's one row.
    fn drawn_pictures(&self) -> Vec<Artifact> {
        let most = if self.listing == Some(Section::Pictures) { self.shown_most } else { PICTURES };
        self.pictures().enumerate().filter(|(at, picture)| *at < most || self.held.pictures().contains(&picture.id)).map(|(_, picture)| picture.clone()).collect()
    }

    fn read_thumbnails(&mut self, cx: &mut Context<Self>) {
        let drawn = self.drawn_pictures();
        self.thumbnails.retain(|id, _| drawn.iter().any(|picture| picture.id == *id));
        let pending: Vec<_> = drawn.into_iter()
            .filter(|a| self.thumbnails.get(&a.id).is_none_or(|(version, img)| *version != a.latest || img.is_none()))
            .collect();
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
        let client = self.client.clone();
        if !self.live {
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

    fn take_output_pictures(&mut self, page: Outputs, cx: &mut Context<Self>) {
        if self.picture_pages == 1 {
            self.output_pictures = Some(page);
            self.read_thumbnails(cx);
            cx.notify();
            return;
        }
        let (client, session, pages) = (self.client.clone(), self.session.clone(), self.picture_pages);
        let task = cx.background_executor().spawn(async move {
            refresh_outputs(page, pages, |cursor| client.session_output_pictures(&session, Some(cursor)).ok_or(())?.map_err(|_| ()))
        });
        self.picture_more = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.picture_more = None;
                if let Ok(page) = result {
                    this.output_pictures = Some(page);
                    this.read_thumbnails(cx);
                }
                cx.notify();
            }).ok();
        }));
    }

    fn more_output_pictures(&mut self, cx: &mut Context<Self>) {
        if self.picture_more.is_some() { return; }
        let Some(before) = self.output_pictures.as_ref().and_then(|page| page.next.clone()) else { return };
        let (client, session) = (self.client.clone(), self.session.clone());
        self.picture_pages += 1;
        let task = cx.background_executor().spawn(async move { client.session_output_pictures(&session, Some(&before)) });
        self.picture_more = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.picture_more = None;
                match result {
                    Some(Ok(page)) => if let Some(pictures) = &mut this.output_pictures {
                        append_outputs(pictures, page);
                        this.read_thumbnails(cx);
                    },
                    _ => this.picture_pages -= 1,
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    fn take_outputs(&mut self, update: Followed<Outputs>, cx: &mut Context<Self>) {
        let page = match update {
            Followed::Now(page) if self.loaded_pages > 1 => page,
            update => {
                self.outputs.take(update);
                self.read_thumbnails(cx);
                cx.notify();
                return;
            }
        };
        let (client, session, pages) = (self.client.clone(), self.session.clone(), self.loaded_pages);
        let task = cx.background_executor().spawn(async move {
            refresh_outputs(page, pages, |cursor| client.session_outputs(&session, Some(cursor)))
        });
        self.more = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.more = None;
                this.outputs.take(once(result));
                this.read_thumbnails(cx);
                cx.notify();
            }).ok();
        }));
    }

    fn more_outputs(&mut self, cx: &mut Context<Self>) {
        if self.more.is_some() { return; }
        let Some(before) = self.outputs.now().and_then(|page| page.next.clone()) else { return };
        let (client, session) = (self.client.clone(), self.session.clone());
        self.loaded_pages += 1;
        let task = cx.background_executor().spawn(async move { client.session_outputs(&session, Some(&before)) });
        self.more = Some(cx.spawn(async move |this, cx| {
            let answer = task.await;
            this.update(cx, |this, cx| {
                this.more = None;
                match (answer, &mut this.outputs) {
                    (Ok(page), Heard::Now(outputs)) => {
                        append_outputs(outputs, page);
                        this.read_thumbnails(cx);
                        // (A page may hold only pictures: on to the next until there's enough to show.)
                        this.read_enough(cx);
                    }
                    _ => this.loaded_pages -= 1,
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    /// Reads on until the list open has as many as it shows, or there are no more.
    fn read_enough(&mut self, cx: &mut Context<Self>) {
        match self.listing {
            Some(Section::Outputs) if self.more_files() && self.files().count() < self.shown_most => self.more_outputs(cx),
            Some(Section::Pictures) if self.more_pictures() && self.pictures().count() < self.shown_most => {
                if self.output_pictures.is_some() { self.more_output_pictures(cx) } else { self.more_outputs(cx) }
            }
            _ => {}
        }
    }

    /// More of what the list cuts short.
    pub(super) fn show_older(&mut self, cx: &mut Context<Self>) {
        if self.listing == Some(Section::Sessions) {
            let earlier = self.activity.upgrade().map_or(0, |bars| self.earlier_shown(bars.read(cx), cx));
            self.shown_most = if earlier == 0 { LIST_FIRST } else { earlier + LIST_MORE };
            self.read_on(cx);
        } else {
            self.shown_most += LIST_MORE;
        }
        self.read_thumbnails(cx);
        self.read_enough(cx);
        cx.notify();
    }

    /// All that ended since you last looked.
    pub(super) fn show_since(&mut self, cx: &mut Context<Self>) {
        self.since_whole = true;
        self.read_on(cx);
        cx.notify();
    }

    /// Reads on where the sessions' list shows more than was read, and there is more. (One that just
    /// failed is read again only when that's asked for.)
    fn read_wanted(&mut self, cx: &mut Context<Self>) {
        if self.listing == Some(Section::Sessions) && self.activity.upgrade().is_some_and(|bars| !bars.read(cx).older_shown().failed) {
            self.read_on(cx);
        }
    }

    fn read_on(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let (most, since) = (self.shown_most, self.since_whole);
        self.activity.update(cx, |bars, cx| {
            let ended = |group: EndedGroup| bars.recent_rows.iter().filter(|row| row.group == group).count();
            let short = if query.is_empty() {
                ended(EndedGroup::Earlier) < most || since && ended(EndedGroup::New) < bars.since_visit()
            } else {
                bars.recent_rows.iter().filter(|row| row.title.to_lowercase().contains(&query)).count() < most
            };
            if short && bars.is_more_older() && !bars.older_shown().reading {
                bars.read_older(cx);
            }
        }).ok();
    }

    /// Scrolled to the end of the sessions' list, more of the older ones it shows by then show,
    /// unless that just failed.
    fn show_older_at_end(&mut self, cx: &mut Context<Self>) {
        if self.listing != Some(Section::Sessions) || !kuvo_ui::long_list::is_near_end(&self.scroll) {
            return;
        }
        let Some(bars) = self.activity.upgrade() else { return };
        let bars = bars.read(cx);
        let older = bars.older_shown();
        let shown = self.earlier_shown(bars, cx);
        if shown > 0 && !older.reading && !older.failed && (bars.recent_rows.len() > shown || bars.is_more_older()) {
            self.show_older(cx);
        }
    }

    /// Opens picture `artifact_id` in the image viewer over the window, among all of them.
    fn open_picture(&mut self, artifact_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(activity) = self.activity.upgrade() else { return };
        let return_focus = activity.read(cx).trigger_focus.clone();
        let client = self.client.clone();
        let here = client.here();
        let images: Vec<Artifact> = self.pictures().cloned().collect();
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
                            Err(kuvo_box::Error::Refused(refusal)) if refusal.status == 404 => crate::pictures::Read::Missing,
                            // (Its computer says why it has none.)
                            Err(kuvo_box::Error::Refused(refusal)) if refusal.status == 410 => {
                                crate::pictures::Read::Failed { why: refusal.message, again: false }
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
                    source_tag: "Pictures".into(),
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

    pub fn open_output(&mut self, artifact: &Artifact, window: &mut Window, cx: &mut Context<Self>) {
        if is_picture(artifact) {
            self.open_picture(&artifact.id, window, cx);
            return;
        }
        let client = self.client.clone();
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
        if on {
            self.hide = None;
            if std::mem::take(&mut self.paused) {
                self.follow_shown(cx);
                self.activity.update(cx, |bars, _| {
                    if let Some(read) = &mut bars.resuming {
                        for (section, active) in self.feeds() {
                            if active { read.waiting.insert(section); }
                        }
                    }
                }).ok();
            }
        } else if self.live && self.hide.is_none() && !self.paused {
            let wait = cx.background_executor().timer(crate::conversation::HIDE_AFTER);
            self.hide = Some(cx.spawn(async move |this, cx| {
                wait.await;
                this.update(cx, |this, _| {
                    this.paused = true;
                    this._outputs = None;
                    this._output_pictures = None;
                    this.pending.clear();
                    this._side = None;
                    this._subagents = None;
                    this._wakes = None;
                    this.hovered = false;
                }).ok();
            }));
        }
        self.activity.update(cx, |bars, cx| bars.set_shown(on, cx)).ok();
    }

    /// `section`'s list in the lines' place.
    pub(super) fn open_list(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.listing = Some(section);
        self.since_whole = false;
        self.shown_most = match section {
            Section::Pictures => GRID_FIRST,
            // (Those from before you last looked show once they're asked for.)
            Section::Sessions => 0,
            _ => LIST_FIRST,
        };
        self.search.update(cx, |field, cx| field.set_text(String::new(), cx));
        self.scroll.set_offset(gpui::Point::default());
        if section == Section::Sessions {
            self.activity.update(cx, |bars, cx| bars.start_older(cx)).ok();
        }
        (self.asking, self.not_done) = (None, None);
        self.read_thumbnails(cx);
        self.read_enough(cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Back from a file, Customize or a list to what opened it (its arrow, Escape).
    pub(super) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.take().is_some() {
            self.reading = None;
        } else if !std::mem::take(&mut self.customizing) {
            self.listing = None;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Cancels the wake-up or stops the check its list asked about.
    pub(super) fn cancel_asked(&mut self, cx: &mut Context<Self>) {
        let Some(Asked::Cancel(cancel)) = self.asking.clone() else { return };
        self.answer(Asked::Cancel(cancel.clone()), "It’s still planned", move |client, session| client.cancel_wake(session, &cancel), cx);
    }

    /// Lets the watch `letters` run `check`, as its question showed it.
    pub(super) fn allow(&mut self, letters: String, check: String, cx: &mut Context<Self>) {
        self.answer(Asked::Allow(letters.clone()), "It’s still paused", move |client, session| client.allow_watch(session, &letters, &check), cx);
    }

    fn answer(&mut self, asked: Asked, still: &'static str, change: impl FnOnce(&BoxClient, &str) -> kuvo_box::Result<()> + Send + 'static, cx: &mut Context<Self>) {
        self.asking = None;
        if self.doing.is_some() {
            return;
        }
        let allowed = matches!(asked, Asked::Allow(_));
        (self.doing, self.not_done) = (Some(asked), None);
        let (client, session, live) = (self.client.clone(), self.session.clone(), self.live);
        cx.spawn(async move |this, cx| {
            let (result, fresh) = cx.background_executor().spawn(async move {
                let result = change(&client, &session);
                (result, (!live).then(|| client.wake_schedule(&session)))
            }).await;
            this.update(cx, |this, cx| {
                // (The list says it's allowed in a moment: not offered again meanwhile.)
                if !(live && allowed && result.is_ok()) {
                    this.doing = None;
                }
                this.not_done = result.err().map(|error| format!("{still}: {}", kuvo_box::accounts::said(&error)));
                if let Some(fresh) = fresh {
                    this.wakes.take(once(fresh));
                }
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    /// Shows `arrival` in the conversation's side panel.
    pub(super) fn open_in_panel(&self, arrival: crate::panel::Arrival, window: &mut Window, cx: &mut App) {
        let opener = self.activity.upgrade().and_then(|bars| bars.read(cx).panel.clone());
        if let Some(opener) = opener {
            opener(arrival, window, cx);
        }
    }

    /// Whether it has room for the longer words, as wide as it was last drawn.
    pub(super) fn is_roomy(&self) -> bool {
        let width = self.width.get();
        width <= px(0.) || width >= CARD_ROOMY
    }

    /// The Activity it draws.
    pub fn bars(&self) -> Option<Entity<WorkBars>> {
        self.activity.upgrade()
    }

    fn preview(&self, name: &str, preview: &Preview, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div().w_full().min_w_0().flex().flex_col().debug_selector(|| "activity-output-preview".into())
            .child(div().id("activity-preview-body").px(ROW_SIDE).py(space::S2)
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

    /// What it shows, under the header that stays while it scrolls: its lines, a section's list, a
    /// file opened from one, or Customize.
    fn content(&self, bars: &WorkBars, cx: &Context<Self>) -> (Option<SummaryHeader>, AnyElement) {
        let header = |id: &str, title: &str, back: &'static str| {
            SummaryHeader::new(format!("activity-{id}"), title.to_owned(), back, cx.listener(|this, _, window, cx| this.back(window, cx)))
        };
        if let Some((name, preview)) = &self.preview {
            (Some(header("preview", name, "Back to Files")), self.preview(name, preview, cx))
        } else if self.customizing {
            (Some(header("customizing", "Customize", "Back to Activity")), self.customize_view(cx))
        } else if let Some(section) = self.listing {
            let all = (section == Section::Sessions).then(|| self.stop_all(bars, cx)).flatten();
            (Some(header(&format!("list-{}", section.id()), section.title(), "Back to Activity").trailing(all)), self.list(section, bars, cx))
        } else if !self.is_ready(bars, cx) {
            let loading = div()
                .debug_selector(|| "activity-loading".into())
                .h(px(72.))
                .flex()
                .items_center()
                .justify_center()
                .child(kuvo_ui::LoadingLabel::new("activity-loading-label", "Loading…"));
            (None, loading.into_any_element())
        } else {
            (None, self.lines(bars, cx))
        }
    }

    pub(super) fn open_customize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.customizing = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Customize: each section with its switch, kept by this computer's box.
    fn customize_view(&self, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let sections = self.sections.read(cx);
        let rows = Section::ALL.into_iter().map(|section| {
            let on = sections.shows(section, cx);
            let model = self.sections.downgrade();
            let selector = format!("activity-customize-{}", section.id());
            div()
                .debug_selector(move || selector)
                .h(SUMMARY_ROW)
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
            .children(rows)
            .children(note)
            .children(sections.failure.clone().map(|why| div().px(ROW_SIDE).pt(space::S1).child(kuvo_ui::Notice::said("activity-customize-failure", kuvo_ui::Tone::Warning, why))))
            .into_any_element()
    }
}

impl Render for ActivityCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(activity) = self.activity.upgrade() else { return div().into_any_element() };
        self.show_older_at_end(cx);
        let bars = activity.read(cx);
        if self.is_ready(bars, cx) {
            self.settle(bars, cx);
        }
        let (ended, cut) = bars.ended();
        let searched = if cut { "Search sessions".to_owned() } else { format!("Search {} sessions", bars.active_rows.len() + ended) };
        if self.search.read(cx).placeholder_text() != searched {
            self.search.update(cx, |field, _| field.set_placeholder(searched));
        }
        let bars = activity.read(cx);
        let c = cx.theme().colors.clone();
        let (header, content) = self.content(bars, cx);
        let measured = self.width.clone();
        // (One floating card at the top of its column, as tall as what it holds and scrolling
        // within past the column's height; nothing closes it but its button.)
        div()
            .id("conversation-activity-popover")
            .debug_selector(|| "conversation-activity-popover".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && (this.preview.is_some() || this.customizing || this.listing.is_some()) {
                    this.back(window, cx);
                    cx.stop_propagation();
                }
            }))
            // (What's new waits while the pointer is on it.)
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                this.hovered = *on;
                cx.notify();
            }))
            .tab_group()
            .w_full()
            .flex_none()
            .max_h_full()
            .flex()
            .flex_col()
            .popover_surface(cx)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(gpui::canvas(
                move |bounds, window, cx| {
                    // (Drawn again once this frame's drawn: a refresh while it's drawn does nothing.)
                    if measured.replace(bounds.size.width) != bounds.size.width {
                        window.defer(cx, |window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            ).absolute().top_0().left_0().w_full().h_0())
            .children(header)
            .child(div().id("activity-scroll").debug_selector(|| "activity-scroll".into()).w_full().min_h_0().flex_shrink(1.).overflow_y_scroll().track_scroll(&self.scroll).child(content))
            .into_any_element()
    }
}
