//! The Marketplace's one page: a field that searches and takes any link, and under it Yours (what
//! this setup has, what needs someone first) and Browse (what it hasn't). The box says every row
//! (`page`); this draws them, and answers a press where it was made.

use kuvo_box::marketplace::look::{self as market_look, Kind, Look, Page, Row};
use kuvo_ui::{CouldntLoad, Empty, LoadingRows, PageLine, RowShape, Tab, UnderlineTabs};

use super::look::Found;
use super::pages::notice;
use super::*;

/// The page's two halves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Half {
    #[default]
    Yours,
    Browse,
}

impl Half {
    fn label(self) -> &'static str {
        match self {
            Half::Yours => "Yours",
            Half::Browse => "Browse",
        }
    }
}

/// What the page asks of the window it's in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarketEvent {
    /// A new session with these words typed, the cursor after them. Nothing is sent.
    Draft(String),
    /// The same for what is for all your work (a skill to write, something to find): it starts in
    /// no project.
    DraftChat(String),
    /// A chat the box began, opened with these words in its message box.
    Chat { session: String, title: Option<String>, draft: String },
}

impl EventEmitter<MarketEvent> for MarketplaceView {}

/// Typed words are asked about once typing rests this long, and a typed link is followed only
/// once it has rested longer: each letter of an address would be another one.
const TYPING: Duration = Duration::from_millis(200);
const PAUSE: Duration = Duration::from_millis(600);

/// The rows' tile, and a page's under its title.
pub(super) const TILE: f32 = 34.;
pub(super) const TILE_LARGE: f32 = 44.;

/// A row added while Browse is open: it stays where it was, with what's next in place of Add.
struct Kept {
    section: String,
    at: usize,
    row: Row,
}

pub(super) struct Home {
    /// None until the first answer says whether there's anything in Yours.
    half: Option<Half>,
    /// What the field's text led to, in place of the two halves.
    pub(super) found: Option<Found>,
    /// The box said the text is words to search for, so "nothing called that" is known.
    searched: bool,
    glance: Option<Task<()>>,
    pub(super) looking: Option<Task<()>>,
    /// Added since this half was opened.
    just: HashSet<String>,
    kept: Vec<Kept>,
    /// Rows whose Add is under way.
    busy: HashSet<String>,
    /// The row the arrow keys are on, by id.
    pub(super) cursor: Option<String>,
    /// Holds the keyboard while it isn't in the field: the rows' and the found thing's.
    pub(super) focus: FocusHandle,
    /// Try Again is under way.
    trying: bool,
    /// What the last thing done ended in, and the skill it deleted, which Undo brings back.
    said: Option<(String, Option<String>)>,
}

impl Home {
    pub(super) fn new(cx: &mut Context<MarketplaceView>) -> Self {
        Self {
            half: None,
            found: None,
            searched: false,
            glance: None,
            looking: None,
            just: HashSet::new(),
            kept: Vec::new(),
            busy: HashSet::new(),
            cursor: None,
            focus: cx.focus_handle(),
            trying: false,
            said: None,
        }
    }

    pub(super) fn say(&mut self, words: String, undo: Option<String>) {
        self.said = Some((words, undo));
    }

    /// Lets go of what the field led to, and of anything still on its way for it.
    fn forget(&mut self) {
        self.found = None;
        self.searched = false;
        self.glance = None;
        self.looking = None;
        self.cursor = None;
    }

    /// The half is left: its rows are where they belong when it's opened again.
    pub(super) fn settle(&mut self) {
        self.just.clear();
        self.kept.clear();
        self.cursor = None;
        self.said = None;
    }

    /// The page couldn't be read this time.
    pub(super) fn tried(&mut self) {
        self.trying = false;
    }

    /// Marked as just added, until this half is left.
    pub(super) fn mark(&mut self, ids: Vec<String>) {
        self.just.extend(ids);
    }

    /// Rows that went from Browse to Yours between two answers stay where they were.
    fn moved(&mut self, was: Option<&Page>, now: &Page) {
        let Some(was) = was else { return };
        let had: HashSet<&str> = was.yours.iter().flat_map(|section| &section.rows).map(|row| row.id.as_str()).collect();
        for row in now.yours.iter().flat_map(|section| &section.rows).filter(|row| !had.contains(row.id.as_str())) {
            self.just.insert(row.id.clone());
            for section in &was.browse {
                if let Some(at) = section.rows.iter().position(|offered| offered.id == row.id) {
                    self.kept.push(Kept { section: section.id.clone(), at, row: section.rows[at].clone() });
                }
            }
        }
        // (Removed again meanwhile: it's offered as before.)
        self.kept.retain(|kept| now.yours.iter().flat_map(|section| &section.rows).any(|row| row.id == kept.row.id));
        self.kept.sort_by_key(|kept| kept.at);
    }
}

impl MarketplaceView {
    pub(super) fn page(&self) -> Option<&Page> {
        match &self.market {
            Reading::Ready(market) => market.page.as_ref(),
            _ => None,
        }
    }

    /// One column, and less room at the sides.
    pub(super) fn narrow(&self) -> bool {
        self.width.get() - SIDES * 2. < TWO_COLUMNS
    }

    pub fn half(&self) -> Half {
        self.home.half.unwrap_or_default()
    }

    /// Opens a half, from its top and with nothing in the field.
    pub fn show_half(&mut self, half: Half, cx: &mut Context<Self>) {
        self.dismiss_import(cx);
        self.close_sheet(cx);
        self.clear_field(cx);
        self.home.half = Some(half);
        self.home.settle();
        self.problem = None;
        self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    /// The page's answer arrived. The first one says which half to open on: with nothing in Yours
    /// there's nothing to see there yet.
    pub(super) fn took_page(&mut self, was: Option<Page>) {
        self.home.trying = false;
        let Some(now) = self.page().cloned() else { return };
        self.home.moved(was.as_ref(), &now);
        if self.home.half.is_none() {
            self.home.half = Some(if now.is_empty() && now.late.is_none() { Half::Browse } else { Half::Yours });
        }
    }

    /// A row as it says itself: its line, its button's words, and how it stands.
    pub fn row_words(&self, id: &str) -> Option<(String, Option<String>, Option<String>)> {
        let row = self.page()?.row(id)?;
        Some((row.line.clone(), row.action.as_ref().map(|action| action.title.clone()), row.state.clone()))
    }

    /// What's under the title: the page's line, and what of it is late.
    pub fn line_words(&self) -> Option<(String, Option<String>)> {
        self.page().map(|page| (page.line.clone(), page.late.clone()))
    }

    // ---- The field ----

    /// The box takes any text and says what it is.
    pub(super) fn looks(&self) -> bool {
        self.client.advertises(market_look::LOOK)
    }

    /// The field changed. What's here is narrowed at once; what the text is, the box says.
    pub(super) fn typed(&mut self, words: String, window: &mut Window, cx: &mut Context<Self>) {
        if words == self.words {
            return;
        }
        let pasted = written_at_once(&self.words, &words) > 1;
        self.words = words;
        self.problem = None;
        self.home.said = None;
        self.drop_add(cx);
        self.home.forget();
        if !self.words.trim().is_empty() {
            self.glance(pasted, window, cx);
        }
        cx.notify();
    }

    /// What's in the field.
    pub fn words(&self) -> &str { &self.words }

    /// Looks at `text` as if it had been pasted: a folder picked or dropped, a collection.
    pub fn look_at(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_add(cx);
        self.home.forget();
        self.problem = None;
        self.words = text.clone();
        self.search.update(cx, |field, cx| field.set_text(text, cx));
        self.glance(true, window, cx);
        cx.notify();
    }

    /// What was being added goes with the text it was for, its key too.
    fn drop_add(&mut self, cx: &mut Context<Self>) {
        if self.looks() && matches!(self.sheet, Some(Sheet::Add(_))) {
            self.close_sheet(cx);
        }
    }

    pub(super) fn clear_field(&mut self, cx: &mut Context<Self>) {
        self.drop_add(cx);
        self.words.clear();
        self.search.update(cx, |field, cx| field.set_text("", cx));
        self.home.forget();
        cx.notify();
    }

    /// Asks what the text is, from the text alone. `now`: pasted, or Return was pressed.
    fn glance(&mut self, now: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.words.trim().to_owned();
        if !self.looks() {
            // COMPAT(2027-03-22): a computer whose Kuvo can't look at links yet only searches.
            self.home.searched = true;
            return;
        }
        let client = self.client.clone();
        let waits = !now;
        self.home.glance = Some(cx.spawn_in(window, async move |this, cx| {
            if waits {
                cx.background_executor().timer(TYPING).await;
            }
            let asked = text.clone();
            let seen = cx.background_executor().spawn(async move { client.market_glance(&asked) }).await;
            let seen = match seen {
                Ok(seen) if !matches!(seen.kind, Kind::Search | Kind::Unknown) => seen,
                Err(error) if now => Look::failed(&error),
                _ => {
                    this.update(cx, |this, cx| {
                        this.home.searched = true;
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            if waits {
                cx.background_executor().timer(PAUSE).await;
            }
            this.update_in(cx, |this, window, cx| {
                if now {
                    // (The link then shows both its ends, and Return is what it led to's.)
                    window.focus(&this.home.focus, cx);
                }
                this.found(text, seen, window, cx);
            })
            .ok();
        }));
    }

    /// Return in the field: what it led to, or looks at once.
    pub(super) fn entered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.words.trim().is_empty() {
            return;
        }
        if self.home.found.is_some() {
            self.main_action(window, cx);
        } else if !self.home.searched {
            self.glance(true, window, cx);
        } else if let Some(id) = self.shown_ids().first().cloned() {
            self.open_row(&id, window, cx);
        }
    }

    pub(super) fn escaped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_field(cx);
        window.focus(&self.search.focus_handle(cx), cx);
    }

    /// ↓ from the field goes to the first row.
    pub(super) fn left_field(&mut self, edge: &PastEdge, window: &mut Window, cx: &mut Context<Self>) {
        if *edge == PastEdge::Down && self.home.found.as_ref().is_none_or(|found| !found.ids().is_empty()) {
            window.focus(&self.home.focus, cx);
            self.walk(1, window, cx);
        }
    }

    /// Steps through the rows; up from the first goes back to the field.
    fn walk(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let ids = match &self.home.found {
            Some(found) => found.ids(),
            None => self.shown_ids(),
        };
        let at = self.home.cursor.as_ref().and_then(|on| ids.iter().position(|id| id == on));
        self.home.cursor = match (at, by > 0) {
            (None, true) => ids.first().cloned(),
            (Some(at), true) => ids.get(at + 1).or(ids.last()).cloned(),
            (None | Some(0), false) => {
                window.focus(&self.search.focus_handle(cx), cx);
                None
            }
            (Some(at), false) => ids.get(at - 1).cloned(),
        };
        cx.notify();
    }

    /// A key while the keyboard is on the page and not in the field.
    fn page_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.home.focus.is_focused(window) {
            return;
        }
        let key = &event.keystroke;
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return;
        }
        let cursor = self.home.cursor.clone();
        match key.key.as_str() {
            "down" => self.walk(1, window, cx),
            "up" => self.walk(-1, window, cx),
            "escape" => {
                if !self.close_read(cx) {
                    self.escaped(window, cx)
                }
            }
            "enter" => match cursor {
                Some(id) if self.home.found.is_some() => self.read_offer(&id, window, cx),
                Some(id) => self.open_row(&id, window, cx),
                None => self.main_action(window, cx),
            },
            "space" => match cursor {
                Some(id) if self.home.found.is_some() => self.choose(&id, cx),
                Some(id) => {
                    if let Some(on) = self.page().and_then(|page| page.row(&id)).filter(|row| row.on_why.is_none()).and_then(|row| row.on) {
                        self.switch_skill(id, !on, window, cx);
                    }
                }
                None => return,
            },
            // (Typing goes on in the field, at the end of what's there.)
            "backspace" => {
                window.focus(&self.search.focus_handle(cx), cx);
                let mut words = self.words.clone();
                words.pop();
                self.search.update(cx, |field, cx| field.set_text(words, cx));
            }
            _ => {
                let Some(typed) = key.key_char.clone().filter(|typed| !typed.chars().any(char::is_control)) else { return };
                window.focus(&self.search.focus_handle(cx), cx);
                self.search.update(cx, |field, cx| field.write(&typed, cx));
            }
        }
        cx.stop_propagation();
    }

    fn field_box(&self, cx: &mut Context<Self>) -> AnyElement {
        let narrow = self.narrow();
        let hint = match (self.looks(), narrow) {
            (true, false) => "Search, or paste a link to a skill or a service",
            (true, true) => "Search, or paste a link",
            (false, _) => "Search",
        };
        if self.search.read(cx).placeholder_text() != hint {
            self.search.update(cx, |field, _| field.set_placeholder(hint.to_owned()));
        }
        let mark = self.home.found.as_ref().map_or(IconName::Search, Found::field_mark);
        let looking = self.home.found.as_ref().is_some_and(|found| found.looking());
        kuvo_ui::SearchField::new("market-search", &self.search)
            .page()
            .mark(mark)
            .busy(looking)
            .on_clear(cx.listener(|this, _, _, cx| this.clear_field(cx)))
            .into_any_element()
    }

    // ---- The page ----

    pub(super) fn home_view(&mut self, cx: &mut Context<Self>) -> (AnyElement, Option<AnyElement>) {
        let head = self.home_header(cx);
        let field = self.field_box(cx);
        let (body, foot) = if self.home.found.is_some() {
            self.found_view(cx)
        } else if !self.words.trim().is_empty() {
            (self.hits(cx), None)
        } else {
            (self.halves(cx), None)
        };
        let page = div()
            .flex()
            .flex_col()
            .child(head)
            .child(div().pt(space::S4).child(field))
            .children(self.problem.clone().map(|problem| div().pt(space::S4).child(notice("market-problem", Tone::Warning, problem))))
            .children(self.said(cx))
            .child(body);
        (page.into_any_element(), foot)
    }

    /// How the last thing done ended, till the next.
    fn said(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (words, undo) = self.home.said.clone()?;
        let mut note = Notice::inline("market-said", Tone::Success, words);
        // (Offered once it's in the deleted ones: that's what is brought back.)
        let deleted = self.skills_area().and_then(|area| area.here.as_ref()).and_then(|here| here.deleted.as_ref());
        let gone = undo.and_then(|name| deleted?.items.iter().map(|item| item.id.clone()).filter(|id| super::pages::deleted_name(id) == name).max());
        if let Some(id) = gone {
            note = note.action("Undo", cx.listener(move |this, _, window, cx| this.restore(id.clone(), window, cx)));
        }
        Some(div().pt(space::S4).child(note).into_any_element())
    }

    fn home_header(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (line, late) = match self.page() {
            Some(page) => (page.line.clone(), page.late.clone()),
            None => ("For every agent, on all your computers.".to_owned(), None),
        };
        let line = PageLine::new("market-line", line)
            .late(late)
            .when(self.unanswered(), |line| {
                line.on_retry("Try Again", self.home.trying, cx.listener(|this, _, _, cx| this.try_again(cx)))
            });
        div()
            .flex()
            .items_start()
            .gap(space::S2)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().debug_selector(|| "market-title".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child("Marketplace"))
                    .child(line),
            )
            .child(self.add_menu(cx))
            .into_any_element()
    }

    pub(super) fn try_again(&mut self, cx: &mut Context<Self>) {
        self.home.trying = true;
        self.read_now(cx);
        cx.notify();
    }

    /// The ways in that aren't a link. Each opens where it's chosen from.
    fn add_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = Button::new("market-add", "Add").icon_after(IconName::ChevronDown);
        let (looks, imports) = (self.looks(), self.client.advertises(kuvo_box::marketplace::SKILL_IMPORT));
        // COMPAT(2027-03-22): a computer whose Kuvo can't look at links adds a service from its form.
        let by_form = !looks && self.add_action().is_some_and(|action| action.enabled);
        let writes = self.writes_skills();
        let view = cx.entity().downgrade();
        PopoverMenu::button("market-add-menu", button, move |_, cx| {
            let does = |act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                let view = view.clone();
                move |window: &mut Window, cx: &mut App| {
                    view.update(cx, |this, cx| act(this, window, cx)).ok();
                }
            };
            cx.new(|cx| {
                let mut menu = Menu::new(cx);
                if looks {
                    menu = menu.entry(MenuEntry::new("Folder or ZIP…").icon(IconName::Folder).on_select(does(Self::pick_folder)));
                }
                if by_form {
                    menu = menu.entry(MenuEntry::new("Integration…").icon(IconName::Grid).on_select(does(Self::open_add)));
                }
                if imports {
                    menu = menu.entry(MenuEntry::new("From Your Other Agents…").icon(IconName::Download).on_select(does(Self::open_import)));
                }
                if writes {
                    menu = menu.entry(MenuEntry::new("New Skill").icon(IconName::Sparkle).on_select(does(Self::new_skill)));
                }
                menu
            })
        })
        .align_right()
        .into_any_element()
    }

    fn new_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.skill_chat(None, window, cx);
    }

    /// Folder or ZIP…: what's in it shows under the field, as a link's would.
    fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: true, multiple: false, prompt: Some("Look Inside".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| this.look_at(path.to_string_lossy().into_owned(), window, cx)).ok();
        })
        .detach();
    }

    /// A folder or a ZIP let go over the page.
    pub(super) fn dropped(&mut self, paths: &[std::path::PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_none() && self.import.is_none() && let Some(path) = paths.first() {
            self.look_at(path.to_string_lossy().into_owned(), window, cx);
        }
    }

    /// Over the page while files are held over it: what letting go does.
    pub(super) fn drop_target(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.looks() || self.sheet.is_some() || self.import.is_some() {
            return None;
        }
        let c = cx.theme().colors.clone();
        Some(
            div()
                .absolute()
                .inset_0()
                .p(space::S4)
                .invisible()
                .group_drag_over::<gpui::ExternalPaths>("marketplace", |style| style.visible())
                .child(
                    div()
                        .size_full()
                        .rounded(radius::CARD)
                        .border_1()
                        .border_color(c.accent)
                        .bg(c.surface)
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(space::S1)
                        .child(div().text_role(TextRole::PaneTitle).text_color(c.text).child("Drop to see what’s inside"))
                        .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child("A skill’s folder, or a ZIP")),
                )
                .into_any_element(),
        )
    }

    fn halves(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.half();
        let tab = |half: Half, id: &'static str, cx: &mut Context<Self>| {
            Tab::new(id, half.label()).selected(on == half).on_click(cx.listener(move |this, _, _, cx| this.show_half(half, cx)))
        };
        let tabs = UnderlineTabs::new("market-tabs").tabs([tab(Half::Yours, "market-tab-yours", cx), tab(Half::Browse, "market-tab-browse", cx)]);
        let body = match (&self.market, self.page().cloned()) {
            (_, Some(page)) => match on {
                Half::Yours => self.yours(&page, cx),
                Half::Browse => self.browse(&page, cx),
            },
            (Reading::Failed(why), _) => {
                let what = if on == Half::Yours { "Couldn’t load what you have" } else { "Couldn’t load what there is to add" };
                div()
                    .pt(space::S6)
                    .child(CouldntLoad::new("market-failed", what).then(why.clone()).retrying(self.home.trying).on_retry(cx.listener(|this, _, _, cx| this.try_again(cx))).like_rows(row_shape()))
                    .into_any_element()
            }
            _ => div()
                .child(ListHeader::new("market-group-header-integrations", "Integrations").meta("What your agents can reach"))
                .child(loading_columns("Loading what you have", 6, !self.narrow()))
                .into_any_element(),
        };
        div().pt(space::S4).flex().flex_col().child(tabs).child(body).into_any_element()
    }

    fn yours(&mut self, page: &Page, cx: &mut Context<Self>) -> AnyElement {
        if page.is_empty() {
            if page.late.is_some() {
                // (Nothing known here isn't nothing there: the line over this says who's late.)
                return div().child(loading_columns("Checking what you have", 4, !self.narrow())).pt(space::S6).into_any_element();
            }
            let imports = self.client.advertises(kuvo_box::marketplace::SKILL_IMPORT);
            let empty = Empty::new("market-empty", "Nothing here yet.")
                .then("Integrations let your agents reach services like Linear or GitHub. Skills teach them how to do something well. Paste a link above, or see what Kuvo has ready.")
                .action(Button::new("market-empty-browse", "Browse").primary().on_click(cx.listener(|this, _, _, cx| this.show_half(Half::Browse, cx))))
                .when(imports, |empty| {
                    empty.action(Button::new("market-empty-import", "From Your Other Agents…").on_click(cx.listener(|this, _, window, cx| this.open_import(window, cx))))
                });
            return div().pt(space::S6).child(empty).children(self.deleted_link(cx)).into_any_element();
        }
        let mut out = Vec::new();
        for section in &page.yours {
            // (What's still looked for comes over the rest, a line of its own each.)
            let (waits, here): (Vec<&Row>, Vec<&Row>) = section.rows.iter().partition(|row| row.kind == "wait");
            let waits: Vec<AnyElement> = waits.into_iter().map(|row| self.page_row(row, false, cx)).collect();
            let rows = self.page_rows(here.into_iter().map(|row| (row, false)).collect(), cx);
            let body = if section.rows.is_empty() {
                let none = if section.id == "skills" { "No skills yet." } else { "No integrations yet." };
                Empty::new(SharedString::from(format!("market-none-{}", section.id)), none)
                    .line()
                    .action(Button::new(SharedString::from(format!("market-none-browse-{}", section.id)), "Browse").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.show_half(Half::Browse, cx))))
                    .into_any_element()
            } else {
                div().flex().flex_col().children(waits).child(rows).into_any_element()
            };
            out.push(group(&section.id, &section.title, &section.line, body));
        }
        if let Some(problem) = self.skills_area().and_then(|area| area.here.as_ref()).and_then(|here| here.problem.clone()) {
            out.push(div().pt(space::S6).child(notice("market-here-problem", Tone::Warning, problem)).into_any_element());
        }
        out.extend(self.deleted_link(cx));
        div().flex().flex_col().children(out).into_any_element()
    }

    fn browse(&mut self, page: &Page, cx: &mut Context<Self>) -> AnyElement {
        let mut out = Vec::new();
        for section in &page.browse {
            let mut rows: Vec<(&Row, bool)> = section.rows.iter().map(|row| (row, false)).collect();
            let kept: Vec<(usize, Row)> = self.home.kept.iter().filter(|kept| kept.section == section.id).map(|kept| (kept.at, page.row(&kept.row.id).cloned().map_or_else(|| kept.row.clone(), |mut now| {
                // (Whose it is and what it does, as it was offered; how it stands, as it is now.)
                if !now.needs {
                    now.line.clone_from(&kept.row.line);
                }
                now.by = None;
                now.place = None;
                now
            }))).collect();
            for (at, row) in &kept {
                rows.insert((*at).min(rows.len()), (row, true));
            }
            if rows.is_empty() {
                continue;
            }
            let body = self.page_rows(rows, cx);
            out.push(group(&section.id, &section.title, &section.line, body));
        }
        if out.is_empty() {
            out.push(div().pt(space::S6).child(Empty::new("market-browse-empty", "You have everything Kuvo lists.").then("Paste a link above to add something else.")).into_any_element());
        }
        div().flex().flex_col().children(out).into_any_element()
    }

    /// The way to Recently Deleted, at the foot of Yours while there's something in it.
    fn deleted_link(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.skills_area()?.here.as_ref()?.deleted.as_ref().filter(|deleted| !deleted.items.is_empty())?;
        let open = Button::new("market-deleted-open", "Recently Deleted").ghost().hanging().opens().on_click(cx.listener(|this, _, window, cx| this.open_deleted(window, cx)));
        Some(div().pt(space::S6).flex().child(open).into_any_element())
    }

    // ---- Search ----

    /// The rows the typed words are in: what's had, then what can be added.
    fn matches(&self) -> (Vec<Row>, Vec<Row>) {
        let words: Vec<String> = self.words.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let Some(page) = self.page() else { return Default::default() };
        let pick = |sections: &[market_look::Section]| {
            let mut rows: Vec<Row> = sections.iter().flat_map(|section| &section.rows).filter(|row| words.iter().all(|word| row.find.contains(word.as_str()))).cloned().collect();
            // (One whose name has it comes before one that only mentions it.)
            rows.sort_by_key(|row| !words.iter().all(|word| row.title.to_lowercase().contains(word.as_str())));
            rows
        };
        (pick(&page.yours), pick(&page.browse))
    }

    fn hits(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (had, offered) = self.matches();
        if had.is_empty() && offered.is_empty() {
            if self.page().is_none() {
                return match &self.market {
                    Reading::Failed(why) => div().pt(space::S4).child(CouldntLoad::new("market-failed", "Couldn’t search").then(why.clone()).retrying(self.home.trying).on_retry(cx.listener(|this, _, _, cx| this.try_again(cx))).like_rows(row_shape())).into_any_element(),
                    _ => div().pt(space::S4).child(loading_columns("Searching", 3, !self.narrow())).into_any_element(),
                };
            }
            // (Not said before the box has: the text may be a link it knows.)
            if !self.home.searched {
                return div().into_any_element();
            }
            let words = self.words.trim().to_owned();
            let then = if self.looks() { "If you’ve seen it somewhere, paste that link here. Or have an agent look for it: it brings back links, and you choose." } else { "An agent can look for it: it brings back links, and you choose." };
            let draft = format!("Find skills or services for “{words}” that I could add to Kuvo. Give me the links, who made each, and what it does.");
            return div()
                .pt(space::S6)
                .child(
                    Empty::new("market-nothing", format!("Nothing called “{words}”."))
                        .then(then)
                        .action(Button::new("market-ask-agent", "Ask an Agent to Find It").on_click(cx.listener(move |_, _, _, cx| cx.emit(MarketEvent::DraftChat(draft.clone()))))),
                )
                .into_any_element();
        }
        let mut out = Vec::new();
        for (id, title, rows) in [("hits-yours", "Yours", &had), ("hits-browse", "You can add", &offered)] {
            if !rows.is_empty() {
                let body = self.page_rows(rows.iter().map(|row| (row, false)).collect(), cx);
                out.push(group(id, title, "", body));
            }
        }
        div().flex().flex_col().children(out).into_any_element()
    }

    /// The rows on screen, in order: the arrow keys' stops.
    fn shown_ids(&self) -> Vec<String> {
        let ids = |rows: &[Row]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        if !self.words.trim().is_empty() {
            let (had, offered) = self.matches();
            return [ids(&had), ids(&offered)].concat();
        }
        let Some(page) = self.page() else { return Vec::new() };
        match self.half() {
            Half::Yours => page.yours.iter().flat_map(|section| ids(&section.rows)).collect(),
            Half::Browse => page
                .browse
                .iter()
                .flat_map(|section| {
                    let mut rows = ids(&section.rows);
                    for kept in self.home.kept.iter().filter(|kept| kept.section == section.id) {
                        rows.insert(kept.at.min(rows.len()), kept.row.id.clone());
                    }
                    rows
                })
                .collect(),
        }
    }

    // ---- Rows ----

    fn open_row(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.page().and_then(|page| page.row(id)).cloned() else { return };
        if let Some(look) = row.look {
            return self.look_at(look, window, cx);
        }
        match row.kind.as_str() {
            "integration" => self.open_app(id, window, cx),
            _ => self.open_skill(id, window, cx),
        }
    }

    /// A row's one button.
    fn press_row(&mut self, row: &Row, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        match (row.kind.as_str(), action) {
            ("skill", "update") => self.open_update(&row.id, window, cx),
            ("skill", "add") => self.add_listed(row.id.clone(), cx),
            ("wait", "stop") => self.stop_looking(Some(row), cx),
            ("integration", "sign-in") => self.open_missing(&row.id, window, cx),
            ("integration", "add") => self.connect_app(&row.id, window, cx),
            _ => self.open_row(&row.id, window, cx),
        }
    }

    /// Adds one of Kuvo's skills from its row, which stays where it is.
    fn add_listed(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.home.busy.insert(id.clone()) {
            return;
        }
        self.problem = None;
        let client = self.client.clone();
        let wanted = id.clone();
        let task = cx.background_executor().spawn(async move { client.add_listed_skill(&wanted) });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            this.update(cx, |this, cx| {
                this.home.busy.remove(&id);
                if let Err(error) = done {
                    this.problem = Some(kuvo_box::accounts::said(&error));
                }
                this.read_now(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// A picture the box serves: a service's logo on its plate, whole; a maker's, to the edges.
    /// Until it's there (or where there is none) the tile has what it's told to.
    pub(super) fn picture_tile(&mut self, size: f32, picture: Option<&str>, logo: bool, icon: Option<&str>, letter: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let frame = div().size(px(size)).flex_none().rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).overflow_hidden().flex().items_center().justify_center();
        let read = picture.map(|route| self.logo(route, cx));
        let shows = || format!("market-picture-{}", slug(picture.unwrap_or_default()));
        match read {
            Some(Logo::Ready(image)) if logo => return frame.debug_selector(shows).bg(c.art.logo_plate).child(img(image).size(px(size * 0.66)).object_fit(gpui::ObjectFit::Contain)).into_any_element(),
            Some(Logo::Ready(image)) => return frame.debug_selector(shows).child(img(image).size_full().rounded(radius::NAV).object_fit(gpui::ObjectFit::Cover)).into_any_element(),
            // (Nothing first and then a letter would be two changes for one picture.)
            Some(Logo::Reading) => return frame.into_any_element(),
            _ => {}
        }
        if let Some(letter) = letter.and_then(|name| name.chars().find(|c| c.is_alphanumeric())) {
            return frame.text_ui(TypeSize::Body).medium().text_color(c.text_muted).child(letter.to_uppercase().to_string()).into_any_element();
        }
        let icon = icon.and_then(|name| IconName::ALL.iter().copied().find(|icon| icon.name() == name)).unwrap_or(IconName::Sparkle);
        frame.child(Icon::new(icon).size(if size > TILE { IconSize::Medium } else { IconSize::Nav }).color(c.icon_on)).into_any_element()
    }

    /// `kept`: added while this half is open, still in its place.
    fn page_row(&mut self, row: &Row, kept: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = row.id.clone();
        let service = row.kind == "integration";
        let maker = (!service && row.picture.is_some()).then(|| row.by.clone()).flatten();
        let tile = self.picture_tile(TILE, row.picture.as_deref(), service, row.icon.as_deref(), maker.as_deref(), cx);
        let mut end: Vec<AnyElement> = Vec::new();
        let action = row.action.as_ref().map(|action| {
            let (pressed, act) = (row.clone(), action.id.clone());
            Button::new(SharedString::from(format!("market-{}-{id}", action.id)), action.title.clone())
                .size(ButtonSize::Small)
                .in_place()
                .loading(self.home.busy.contains(&id))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.press_row(&pressed, &act, window, cx);
                }))
                .into_any_element()
        });
        if kept && !row.needs {
            let words = row.state.clone().filter(|_| service).unwrap_or_else(|| "Added".to_owned());
            let draft = try_words(&row.title, !service);
            end.push(added(format!("market-added-{id}"), words, cx));
            end.push(
                Button::new(SharedString::from(format!("market-try-{id}")), "Try It")
                    .size(ButtonSize::Small)
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(MarketEvent::Draft(draft.clone()));
                    }))
                    .into_any_element(),
            );
        } else {
            if let Some(state) = &row.state {
                let key = format!("market-status-{id}");
                end.push(div().debug_selector(move || key).text_ui(TypeSize::Caption).text_color(c.text_faint).child(state.clone()).into_any_element());
            }
            end.extend(action);
            if let Some(on) = row.on {
                end.push(self.row_switch(row, on, cx));
            }
        }
        let line = div().truncate().text_role(TextRole::RowDetail).text_color(if row.needs { c.warning_text } else { c.text_muted }).child(match row.until {
            Some(until) => row.line.replace("{time}", &crate::time::clock_after(until)),
            None => row.line.clone(),
        });
        let cursor = self.home.cursor.as_deref() == Some(id.as_str());
        let fresh = !kept && self.home.just.contains(&id);
        let pressed = id.clone();
        let mut drawn = ListRow::new(SharedString::from(format!("market-item-{id}")), row.title.clone())
            .inset()
            .spacing(RowSpacing::Dense)
            .selected(cursor || fresh)
            .start_slot(tile)
            .description_element(line);
        let open = cx.listener(move |this, _: &ClickEvent, window, cx| this.open_row(&pressed, window, cx));
        drawn = if row.kind == "collection" { drawn.opens(open) } else { drawn.on_click(open) };
        // (The name comes first: whoever made it takes at most about a third of the row.
        let room = self.width.get() - SIDES * 2.;
        // Where it is, when that isn't everywhere, matters more than who made it, and gets half.)
        let room = if self.narrow() { room } else { room.min(MAX_W) / 2. };
        let (extra, most) = match &row.place {
            Some(place) => (Some(place), (room * 0.5).min(260.)),
            None => (row.by.as_ref(), (room * 0.35).min(180.)),
        };
        if let Some(by) = extra.cloned().filter(|by| !by.is_empty()) {
            drawn = drawn.title_extra(div().max_w(px(most)).truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(by));
        }
        for part in end {
            drawn = drawn.end_slot(part);
        }
        ruled(drawn, cursor.then(|| self.keeps_in_view(cx)))
    }

    fn row_switch(&self, row: &Row, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let (id, why) = (row.id.clone(), row.on_why.clone());
        let tip: SharedString = why.clone().unwrap_or_else(|| if on { "On: every agent can use it".into() } else { "Off: no agent uses it".into() }).into();
        let selector = format!("market-switch-{id}");
        let view = cx.entity().downgrade();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex_none()
            .tooltip(move |_, cx| Tooltip::new(tip.clone()).build(cx))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(Switch::new(SharedString::from(format!("market-switch-control-{id}")), on).disabled(why.is_some()).on_change(move |on, window, cx| {
                view.update(cx, |this, cx| this.switch_skill(id.clone(), on, window, cx)).ok();
            }))
            .into_any_element()
    }

    /// Scrolls the page to the row the arrow keys are on, where it's outside what shows.
    pub(super) fn keeps_in_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let scroll = self.page_scroll.clone();
        let view = cx.entity().downgrade();
        canvas(
            move |row, _, cx| {
                let shown = scroll.bounds();
                let over = shown.top() - row.top();
                let under = row.bottom() - shown.bottom();
                let by = if over > px(0.) { over + space::S2 } else if under > px(0.) { -(under + space::S2) } else { return };
                let mut at = scroll.offset();
                at.y += by;
                scroll.set_offset(at);
                view.update(cx, |_, cx| cx.notify()).ok();
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// Rows two to a line where there's room for both, one to a line in a narrow window.
    fn page_rows(&mut self, rows: Vec<(&Row, bool)>, cx: &mut Context<Self>) -> AnyElement {
        let drawn: Vec<AnyElement> = rows.into_iter().map(|(row, kept)| self.page_row(row, kept, cx)).collect();
        in_columns(drawn, !self.narrow())
    }

    pub(super) fn home_keys(&self, cx: &mut Context<Self>) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(|this, event: &KeyDownEvent, window, cx| this.page_key(event, window, cx))
    }
}

/// How many characters came into the field with one change: more than one was pasted.
fn written_at_once(was: &str, now: &str) -> usize {
    let (was, now): (Vec<char>, Vec<char>) = (was.chars().collect(), now.chars().collect());
    let before = was.iter().zip(&now).take_while(|(a, b)| a == b).count();
    let after = was[before..].iter().rev().zip(now[before..].iter().rev()).take_while(|(a, b)| a == b).count();
    now.len() - before - after
}

/// The shape the page's rows have, for the ones still being read and the one that failed.
pub(super) fn row_shape() -> RowShape {
    RowShape::new(px(TILE)).spacing(RowSpacing::Dense).inset().end(px(64.))
}

/// How Try It starts a message. (A skill's title can be a sentence of its own.)
pub(super) fn try_words(title: &str, skill: bool) -> String {
    if skill { format!("Use “{title}” to ") } else { format!("Use {title} to ") }
}

/// A check and what came of a press, where the button was.
pub(super) fn added(selector: String, words: String, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .debug_selector(move || selector)
        .flex_none()
        .flex()
        .items_center()
        .gap(space::S1_5)
        .child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success))
        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words))
        .into_any_element()
}

/// A row with a hairline under it, at the foot of the taller of two side by side.
pub(super) fn ruled(row: ListRow, over: Option<AnyElement>) -> AnyElement {
    div().relative().h_full().flex().flex_col().child(row).child(div().flex_1()).child(Divider::horizontal()).children(over).into_any_element()
}

/// Rows still on their way, in as many columns as they'll have.
fn loading_columns(words: &str, count: usize, two: bool) -> AnyElement {
    let column = |id: &'static str| LoadingRows::new(id, words.to_owned(), row_shape()).count(count);
    if !two {
        return column("market-loading").into_any_element();
    }
    let half = |id| div().flex_1().min_w_0().child(column(id));
    div().flex().gap(space::S6).child(half("market-loading")).child(half("market-loading-beside")).into_any_element()
}

pub(super) fn in_columns(rows: Vec<AnyElement>, two: bool) -> AnyElement {
    if !two {
        return div().flex().flex_col().children(rows).into_any_element();
    }
    let mut lines = Vec::new();
    let mut rows = rows.into_iter();
    while let Some(left) = rows.next() {
        let right = rows.next();
        lines.push(div().flex().items_stretch().gap(space::S6).child(div().flex_1().min_w_0().child(left)).child(div().flex_1().min_w_0().children(right)));
    }
    div().flex().flex_col().children(lines).into_any_element()
}

pub(super) fn group(id: &str, title: &str, line: &str, body: AnyElement) -> AnyElement {
    let key = format!("market-group-{id}");
    let header = ListHeader::new(SharedString::from(format!("market-group-header-{id}")), title.to_owned()).meta(line.to_owned());
    div().debug_selector(move || key).flex().flex_col().child(header).child(body).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_pasted_over_a_longer_one_is_a_paste() {
        assert_eq!(written_at_once("https://github.com/acme/unreachable", "https://github.com/acme/kit"), 3);
        assert_eq!(written_at_once("", "acme/kit"), 8);
        assert_eq!(written_at_once("acme/ki", "acme/kit"), 1);
        assert_eq!(written_at_once("acme/kit", "acme/ki"), 0);
    }
}
