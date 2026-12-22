//! The Marketplace (#750): integrations to connect, ready-made bots and skills, free, for the
//! whole setup. The box serves all of it (`kuvo/marketplace`, PROTOCOL.md "Marketplace"): the
//! catalog, its categories and counts, what's added and connected, each logo, and the words of every
//! action and form. This view draws what it says, by area (the sidebar: Integrations, Bots,
//! Skills) as a calm two-column list narrowed by filter chips over it (#5311), and sends what you do
//! from sheets over it: Connect, Add Integration from one field, Add an agent, a skill's preview,
//! and the box's forms.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Image, IntoElement, KeyDownEvent, Render,
    SharedString, Task, Window, canvas, div, img, prelude::*, px,
};
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_box::marketplace::{
    AddAgent, AddIntegration, AgentDetails, AgentOptions, AppDetails, Connected, FormField, Market, MarketAction, MarketArea,
    MarketComputer, MarketForm, MarketItem, MarketQuery, SignIn, SkillDetails, SkillFile, SkillPreview,
};
use kuvo_ui::output::{DiffView, parse_patch};
use kuvo_box::typed::ModelRef;
use kuvo_ui::menu::{Menu, MenuEntry, PopoverMenu, Tooltip};
use kuvo_ui::small::{FilterChip, Switch};
use kuvo_ui::text_field::{TextField, TextFieldEvent};
use kuvo_ui::theme::{MONO_FONT, radius, space};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Divider, Icon, IconName, IconSize, ListHeader, ListRow, NavRow, Notice, RowSpacing, StyledType, TextRole, Tone, TypeSize};

use crate::areas::{Reachability, Reading};

mod sign_ins;
mod skill_editor;
mod skill_import;
pub use sign_ins::{RowWords, SheetWords};
pub use skill_editor::{EditorEvent, SkillEditorView};

/// The Marketplace's three areas, as its sidebar lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Apps,
    Agents,
    Skills,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Apps, Section::Agents, Section::Skills];

    /// Its id in the box's answer.
    pub fn id(self) -> &'static str {
        match self {
            Section::Apps => "apps",
            Section::Agents => "agents",
            Section::Skills => "skills",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Apps => "Integrations",
            Section::Agents => "Bots",
            Section::Skills => "Skills",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Section::Apps => IconName::Grid,
            Section::Agents => IconName::Bots,
            Section::Skills => IconName::Sparkle,
        }
    }
}

/// A bot made from an agent on this window's computer: the workspace opens its conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotMade {
    pub bot: String,
    pub session: String,
}

#[derive(Clone, Copy)]
pub(crate) enum BotStart {
    New,
    Import,
}

impl EventEmitter<BotStart> for MarketplaceView {}
impl EventEmitter<BotMade> for MarketplaceView {}

#[derive(Clone)]
enum Logo {
    Reading,
    Ready(Arc<Image>),
    None,
}

/// What a form the box describes does when it's sent.
#[derive(Clone, Debug, PartialEq)]
enum FormFor {
    Create,
    Edit { id: String, was: Option<String> },
    Preview,
}

struct FormSheet {
    form: MarketForm,
    fields: Vec<(FormField, Entity<TextField>)>,
    /// Each choice field's pick.
    picked: HashMap<String, String>,
    target: FormFor,
    saving: Option<Task<()>>,
}

struct AppSheet {
    id: String,
    details: Reading<AppDetails>,
    /// The form connecting asks for (a token), as its details describe it.
    fields: Vec<(FormField, Entity<TextField>)>,
    sign_in: Option<SignIn>,
    callback: Entity<TextField>,
    /// The Add sheet it was opened from, to go back to once connected.
    then: Option<Box<Sheet>>,
    /// Each computer's sign-in, where the box keeps them per computer (#5457).
    checklist: sign_ins::Checklist,
    /// Opened for one computer's sign-in (its key; from its row in the Vault, #5638): read so.
    focus: Option<String>,
}

struct AgentSheet {
    id: String,
    details: Reading<AgentDetails>,
    computer: Option<String>,
    options: Reading<AgentOptions>,
    model: Option<ModelRef>,
    /// The routines turned on (each starts off).
    on: HashSet<String>,
    name: Entity<TextField>,
    request: String,
}

#[derive(Clone)]
enum PreviewSource {
    Link(String),
    Update(String),
}

struct PreviewSheet {
    source: PreviewSource,
    preview: Reading<SkillPreview>,
    file: usize,
    /// The revision an update replaces.
    was: Option<String>,
}

struct SkillSheet {
    id: String,
    details: Reading<SkillDetails>,
    file: usize,
}

/// A skill with a newer version: what changes, and Update to install it.
struct UpdateSheet {
    id: String,
    details: Reading<SkillDetails>,
    /// The changed file whose diff shows.
    picked: usize,
}

/// Add Integration: one field for a link or a command, what the box makes of it, its name, where a
/// command runs, the key four fields for a link that takes one, and the advanced settings folded
/// away.
struct AddSheet {
    key: Entity<TextField>,
    key_name: Entity<TextField>,
    /// Shown only after both usual headers were refused.
    header: Entity<TextField>,
    custom_header: bool,
    /// Why both headers were refused: shown in place beside Header name.
    header_problem: Option<String>,
    host: Option<String>,
    needs_key: bool,
    suggestion: Option<kuvo_box::marketplace::KeySuggestion>,
    chosen: Option<kuvo_box::marketplace::KeySuggestion>,
    input: Entity<TextField>,
    name: Entity<TextField>,
    /// The name the box suggested last: a name typed over it stays as typed.
    suggested: String,
    /// What the box last made of what's typed (`web`, `local`): kept while a later check says why
    /// not, so where it runs and what's under Advanced stay to be fixed.
    kind: Option<String>,
    check_problem: Option<String>,
    /// The name checked is taken there already: said under the name, the rest still shown.
    name_taken: bool,
    /// Whether the name suggested is taken, as the last check without a name of your own said for
    /// what's typed and where (none: not asked since either changed).
    suggested_taken: Option<bool>,
    /// The sheet's words for Add Integration.
    words: AddWords,
    /// Where a command runs (a computer's key): this one until another is picked.
    computer: Option<String>,
    advanced: bool,
    /// Headers for a link, variables for a command: each a name and a value.
    pairs: Vec<(Entity<TextField>, Entity<TextField>)>,
    codemode: bool,
    /// Each check asked, so only the last one's answer shows.
    asked: usize,
    checking: Option<Task<()>>,
    saving: Option<Task<()>>,
    _typed: gpui::Subscription,
}

impl AddSheet {
    fn clear_headers(&mut self, cx: &mut Context<MarketplaceView>) {
        self.header.update(cx, |field, cx| field.set_text("", cx));
        self.custom_header = false;
        self.header_problem = None;
        self.pairs.clear();
    }

    fn clear_key(&mut self, cx: &mut Context<MarketplaceView>) {
        self.chosen = None;
        self.key_name.update(cx, |field, cx| field.set_text("", cx));
        self.clear_headers(cx);
    }

    fn missing_key(&self, cx: &App) -> bool {
        self.chosen.as_ref().is_some_and(|k| k.shared)
            || (self.needs_key && self.chosen.is_none() && self.key.read(cx).text().is_empty())
    }

    fn kind(&self) -> Option<&str> {
        self.kind.as_deref()
    }
}

/// Add Integration's title, its field's label and its button.
#[derive(Clone)]
struct AddWords {
    title: String,
    label: String,
    submit: String,
}

enum Sheet {
    Add(AddSheet),
    App(AppSheet),
    Form(FormSheet),
    Agent(AgentSheet),
    Preview(PreviewSheet),
    Skill(SkillSheet),
    Update(UpdateSheet),
}

/// A row's lines under its name: a link of your own says where it is (in place of words of its
/// own), and a local integration its computer.
fn row_lines(item: &MarketItem) -> (String, Option<String>) {
    let on = item.is_local().then(|| item.computer_name.clone()).flatten().filter(|name| !name.is_empty()).map(|name| format!("On {name}"));
    let summary = item.address.clone().filter(|address| !address.is_empty()).unwrap_or_else(|| item.summary.clone());
    match on {
        Some(on) if summary.is_empty() => (on, None),
        Some(on) => (summary, Some(on)),
        None => (summary, item.detail.clone().or_else(|| item.location.clone())),
    }
}

/// The catalog's widest; two columns down to this width, one below it.
const MAX_W: f32 = 880.;
const TWO_COLUMNS: f32 = 620.;

/// How often the open integration's sheet asks again while the same computers are still settling:
/// the first wait is the box's, then twice as long each time, at most this.
const SETTLE_MOST: Duration = Duration::from_secs(30);
/// How long the same settling rows are followed before the sheet waits for it to be opened again.
const SETTLE_FOR: Duration = Duration::from_secs(120);

/// A settling sheet read's backoff: which rows are settling, the next wait, and how long they've
/// been waiting unchanged.
struct Settle {
    pending: String,
    delay: Duration,
    waited: Duration,
}

/// The open sheet's rows still settling (being checked, or waiting for the integration or key), as
/// its backoff key: unchanged rows keep the same wait, and a change starts again from the box's.
fn settling_rows(item: &MarketItem) -> String {
    item.sign_ins
        .iter()
        .filter(|row| matches!(row.state.as_str(), "checking" | "waiting-for-integration" | "waiting-for-key"))
        .map(|row| format!("{}:{}", row.computer, row.state))
        .collect::<Vec<_>>()
        .join(",")
}

pub struct MarketplaceView {
    client: BoxClient,
    /// An integration's sheet's body, as it scrolls (to the row it was opened for, #5638): each
    /// one starts at its top; other sheets keep their own.
    sheet_scroll: gpui::ScrollHandle,
    /// The agent sheet's model picker, open or not.
    model_menu: kuvo_ui::menu::PopoverMenuHandle,
    visible: bool,
    section: Section,
    category: Option<String>,
    /// Integrations: only those added (the Added chip).
    added: bool,
    /// Integrations: only those still to sign in on some computer (the Not Signed In chip).
    missing: bool,
    search: Entity<TextField>,
    words: String,
    market: Reading<Market>,
    reachability: Reachability,
    reading: Option<Task<()>>,
    typing: Option<Task<()>>,
    /// Reads the page again when the box said it's still completing it.
    again: Option<Task<()>>,
    /// The last known catalog on this visit had bots to search. Keep the field
    /// while reading matches so it doesn't lose focus between keystrokes.
    bots_searchable: bool,
    /// The next read's answer waits for this (a test's).
    #[cfg(feature = "stand-in")]
    held_read: Option<async_channel::Receiver<()>>,
    /// Reads an open integration's sheet again while the box is still checking it.
    sheet_again: Option<Task<()>>,
    /// The open sheet's backoff while its computers are still settling.
    sheet_settle: Option<Settle>,
    logos: HashMap<String, Logo>,
    sheet: Option<Sheet>,
    sheet_focus: FocusHandle,
    sheet_problem: Option<String>,
    working: bool,
    /// What went wrong with the last thing you did on the page, until the next.
    problem: Option<String>,
    /// The catalog's width as last drawn: one column or two.
    width: Rc<Cell<f32>>,
    /// A sign-in being followed until it finishes.
    following: Option<Task<()>>,
    /// A sheet's action asked first, in the box's words, over its sheet.
    confirming: Option<MarketAction>,
    confirm_focus: FocusHandle,
    /// Where its page and its categories are scrolled: kept while it's hidden.
    page_scroll: gpui::ScrollHandle,
    /// Whether this app's reads wait for the box (not in tests and shots).
    live: bool,
    /// New Skill or Edit, on its own page in place of the list (a box with
    /// `marketplace.skills.editor`); the sidebar stays.
    editor: Option<(Entity<SkillEditorView>, [gpui::Subscription; 2])>,
    /// Its title as the window last had it.
    editor_title: Option<(String, String)>,
    /// Import from the other coding agents installed on this computer (`skill-import`).
    import: Option<skill_import::ImportDialog>,
    import_scan: Option<Task<()>>,
    import_apply: Option<Task<()>>,
    /// The box's quiet line for each computer it knows is away, by key, for an integration's
    /// computers (#994); and the one Try Again is reaching again.
    stale: HashMap<String, crate::stale::Line>,
    stale_retrying: Option<String>,
}

impl MarketplaceView {
    pub fn new(client: BoxClient, live: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextField::new(cx).in_frame().submits_on_enter(true).placeholder("Search"));
        cx.subscribe_in(&search, window, |this, field, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Changed => {
                let words = field.read(cx).text().to_owned();
                this.typed(words, cx);
            }
            TextFieldEvent::Submit(words) => {
                if this.section == Section::Skills && is_link(words) {
                    this.preview_from(words.trim().to_owned(), window, cx);
                }
            }
            TextFieldEvent::Cancel => {}
        })
        .detach();
        Self {
            page_scroll: gpui::ScrollHandle::new(),
            client,
            model_menu: Default::default(),
            visible: false,
            section: Section::Apps,
            category: None,
            added: false,
            missing: false,
            search,
            words: String::new(),
            market: Reading::NotYet,
            reachability: Reachability::Unanswered,
            reading: None,
            typing: None,
            again: None,
            bots_searchable: false,
            #[cfg(feature = "stand-in")]
            held_read: None,
            sheet_again: None,
            sheet_settle: None,
            logos: HashMap::new(),
            sheet: None,
            sheet_focus: cx.focus_handle(),
            sheet_problem: None,
            working: false,
            problem: None,
            width: Rc::new(Cell::new(MAX_W)),
            following: None,
            confirming: None,
            confirm_focus: cx.focus_handle(),
            live,
            editor: None,
            editor_title: None,
            import: None,
            import_scan: None,
            import_apply: None,
            stale: HashMap::new(),
            stale_retrying: None,
            sheet_scroll: gpui::ScrollHandle::new(),
        }
    }

    pub(crate) fn reachability(&self) -> Reachability {
        self.reachability
    }

    /// Shown or not: read as it's shown (after the first time, what it said last shows at once).
    pub fn shown(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.read_now(cx);
        } else if matches!(self.sheet, Some(Sheet::Add(_))) {
            self.close_sheet(cx);
        }
    }

    pub fn read_again(&mut self, cx: &mut Context<Self>) {
        if self.visible {
            self.read_now(cx);
        }
    }

    /// The window's title: the area, beside "Marketplace" (a skill's page: its name, beside the
    /// box's word for where it's from).
    pub fn title(&self, cx: &App) -> (SharedString, Option<SharedString>) {
        if let Some((title, beside)) = self.editor.as_ref().and_then(|(editor, _)| editor.read(cx).title(cx)) {
            return (title.into(), Some(beside.into()));
        }
        (self.section_label(self.section).to_owned().into(), Some("Marketplace".into()))
    }

    /// The skill page open, if one is.
    pub fn skill_editor(&self) -> Option<&Entity<SkillEditorView>> {
        self.editor.as_ref().map(|(editor, _)| editor)
    }

    /// Whether skills are written on a page of their own.
    fn writes_skills_on_a_page(&self) -> bool {
        self.client.advertises(kuvo_box::marketplace::SKILL_EDITOR)
    }

    /// New Skill (`skill` none) or Edit, on its own page.
    pub fn open_skill_editor(&mut self, skill: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_sheet(cx);
        self.leave_skill_editor(cx);
        self.section = Section::Skills;
        let editor = cx.new(|cx| SkillEditorView::new(self.client.clone(), skill, window, cx));
        let events = cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| {
            this.editor = None;
            this.editor_title = None;
            if *event == EditorEvent::Saved || this.visible {
                this.read_now(cx);
            }
            cx.notify();
        });
        // (The window's title follows its name as it's typed.)
        let titled = cx.observe(&editor, |this, editor, cx| {
            let title = editor.read(cx).title(cx);
            if title != this.editor_title {
                this.editor_title = title;
                cx.notify();
            }
        });
        self.editor = Some((editor, [events, titled]));
        self.editor_title = None;
        cx.notify();
    }

    /// Leaves a skill's page for the list (what's written stays held by the box).
    fn leave_skill_editor(&mut self, cx: &mut Context<Self>) {
        if let Some((editor, _)) = self.editor.take() {
            editor.update(cx, |editor, cx| editor.leave(cx));
            self.editor_title = None;
            cx.notify();
        }
    }

    /// The main computer didn't answer: the page's line says so, with Try Again. (Never for Bots:
    /// they come from the catalog, not from the list it keeps.)
    fn unanswered(&self) -> bool {
        self.section != Section::Agents && matches!(&self.market, Reading::Ready(market) if market.unanswered())
    }

    /// Use the catalog's own Bots heading when available.
    fn section_label(&self, section: Section) -> &str {
        if section == Section::Agents && let Reading::Ready(market) = &self.market
            && let Some(area) = market.area(section.id()) {
            return &area.title;
        }
        section.label()
    }

    /// Whether only added integrations are shown (the Added chip).
    pub fn added_only(&self) -> bool {
        self.added
    }

    /// The category picked, if one is.
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }
    fn add_action(&self) -> Option<&MarketAction> {
        self.area()?.add_integration()
    }

    pub fn add_button_title(&self) -> Option<&str> {
        self.add_action().map(|action| action.title.as_str())
    }

    /// The open Add Integration sheet's title, field label and button.
    pub fn add_sheet_words(&self) -> Option<(String, String, String)> {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return None };
        Some((sheet.words.title.clone(), sheet.words.label.clone(), sheet.words.submit.clone()))
    }

    /// A listed item's status in the box's words ("Signed in on 1 of 4 computers").
    pub fn item_status(&self, id: &str) -> Option<String> {
        self.area()?.items.iter().find(|item| item.id == id)?.status.as_ref().map(|status| status.words.clone())
    }

    /// The look a listed bot's row draws.
    pub fn bot_look(&self, id: &str) -> Option<Look> {
        self.area()?.items.iter().find(|item| item.id == id).map(item_look)
    }

    /// The look the open Add Bot sheet draws.
    pub fn sheet_bot_look(&self) -> Option<Look> {
        let Some(Sheet::Agent(sheet)) = &self.sheet else { return None };
        let Reading::Ready(details) = &sheet.details else { return None };
        Some(item_look(&details.item))
    }

    /// The open area's line under its title, in the box's words (how its list stands, where it
    /// isn't confirmed).
    pub fn area_line(&self) -> Option<String> {
        self.area().map(|area| area.line.clone())
    }

    /// The open integration's sheet: its status in the box's words.
    pub fn sheet_status(&self) -> Option<String> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        let Reading::Ready(details) = &sheet.details else { return None };
        details.item.status.as_ref().map(|status| status.words.clone())
    }

    /// A listed item's lines under its name, as its row shows them.
    pub fn item_lines(&self, id: &str) -> Option<(String, Option<String>)> {
        self.area()?.items.iter().find(|item| item.id == id).map(row_lines)
    }

    pub fn section(&self) -> Section {
        self.section
    }

    /// Opens an area (Bots, from New Bot), from the top.
    pub fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.pick_section(section, cx);
    }

    /// Integrations, with one integration's sheet open, by its id (from its token's row in the
    /// Vault, which is managed here: #5638). With `computer`, the sheet is for that computer's
    /// sign-in: its row is shown and marked, with its actions, and nothing is ticked.
    /// A sign-in under way for that computer goes on; one the open sheet had for another is canceled.
    pub fn open_integration(&mut self, id: &str, computer: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_section(Section::Apps, cx);
        if self.still_on(id, computer) && matches!(&self.sheet, Some(Sheet::App(sheet)) if sheet.sign_in.is_some()) {
            self.reread_app(cx);
            return;
        }
        self.close_sheet(cx);
        self.open_app_on(id, None, computer.map(str::to_owned), window, cx);
    }

    /// A skill's page, from outside the Marketplace.
    pub fn open_skill_page(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_section(Section::Skills, cx);
        self.close_sheet(cx);
        self.open_skill(id, window, cx);
    }

    fn query(&self) -> MarketQuery {
        let words = if self.section == Section::Skills && is_link(&self.words) { String::new() } else { self.words.clone() };
        let added = self.added && self.section == Section::Apps;
        let missing = self.missing && self.section == Section::Apps;
        MarketQuery { words, category: self.category.clone(), added, missing }
    }

    fn read_now(&mut self, cx: &mut Context<Self>) {
        self.forget_bots(cx);
        self.read(false, cx);
    }

    /// Try Again, from the bar. A bot catalog that couldn't be read is checked again first: the
    /// box would otherwise repeat what its last check came to.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        let check = self.section == Section::Agents;
        self.forget_bots(cx);
        self.read(check, cx);
    }

    /// Bots, loading: what an earlier search or visit listed says nothing about this one.
    fn forget_bots(&mut self, cx: &mut Context<Self>) {
        if self.section == Section::Agents {
            self.market = Reading::NotYet;
            cx.notify();
        }
    }

    /// Reads the page as it's asked for now, in place of any read under way; what's shown stays
    /// until it answers. `check`: the box checks its catalog first.
    fn read(&mut self, check: bool, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let query = self.query();
        #[cfg(feature = "stand-in")]
        let held = self.held_read.take();
        #[cfg(not(feature = "stand-in"))]
        let held: Option<async_channel::Receiver<()>> = None;
        let read = cx.background_executor().spawn(async move {
            // (Refused by a box that can't: the page still says what it knows.)
            if check && let Err(error) = client.refresh_marketplace() && !matches!(error, kuvo_box::Error::Refused(_)) {
                return Err(error);
            }
            client.marketplace(&query)
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            if let Some(held) = held {
                let _ = held.recv().await;
            }
            this.update(cx, |this, cx| this.take(result, cx)).ok();
        }));
    }

    /// Let a test deliver the next read's answer when it likes.
    #[cfg(feature = "stand-in")]
    pub fn hold_read(&mut self) -> async_channel::Sender<()> {
        let (release, held) = async_channel::bounded(1);
        self.held_read = Some(held);
        release
    }

    fn take(&mut self, result: kuvo_box::Result<Market>, cx: &mut Context<Self>) {
        match result {
            Ok(market) => {
                self.reachability = Reachability::Reached;
                // (The box is still completing it: read again then, as it says. Bots it listed stay
                // meanwhile: it may be completing only the integrations.)
                self.again = market.read_again_in.map(|ms| cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(ms.clamp(500, 30_000))).await;
                    this.update(cx, |this, cx| this.read(false, cx)).ok();
                }));
                let bots = self.section == Section::Agents;
                let unread = market.bots_problem().filter(|_| bots).map(str::to_owned);
                if bots && unread.is_none() && let Some(area) = market.area(Section::Agents.id()) {
                    self.bots_searchable = area.count > 0;
                }
                self.market = match unread {
                    Some(why) => Reading::Failed(why),
                    None => Reading::Ready(market),
                };
            }
            Err(error) => {
                self.reachability = Reachability::Unreachable;
                // (What it said last stays while it can't say more; Bots say they couldn't be read.)
                if self.section == Section::Agents || !matches!(self.market, Reading::Ready(_)) {
                    self.market = Reading::Failed(kuvo_box::accounts::said(&error));
                }
            }
        }
        cx.notify();
    }

    fn typed(&mut self, words: String, cx: &mut Context<Self>) {
        if words == self.words {
            return;
        }
        self.words = words;
        // (What the words before found, or are still finding, is never shown for these.)
        if self.section == Section::Agents {
            self.reading = None;
            self.forget_bots(cx);
        }
        self.typing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            this.update(cx, |this, cx| {
                this.problem = None;
                this.read_now(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn pick_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.leave_skill_editor(cx);
        if self.section == section && self.category.is_none() && !self.added && !self.missing {
            return;
        }
        self.bots_searchable = false;
        // (Why Bots couldn't be read says nothing about another area.)
        if self.section == Section::Agents && matches!(self.market, Reading::Failed(_)) {
            self.market = Reading::NotYet;
        }
        self.section = section;
        self.category = None;
        self.added = false;
        self.missing = false;
        self.problem = None;
        if self.visible {
            self.read_now(cx);
        }
        cx.notify();
    }

    fn pick_category(&mut self, category: Option<String>, cx: &mut Context<Self>) {
        self.leave_skill_editor(cx);
        if self.category == category {
            return;
        }
        self.category = category;
        self.read_now(cx);
        cx.notify();
    }

    /// The Added chip turned on or off (Not Signed In goes off: it's one or the other).
    fn pick_added(&mut self, added: bool, cx: &mut Context<Self>) {
        if self.added == added {
            return;
        }
        self.added = added;
        self.missing = false;
        self.problem = None;
        self.read_now(cx);
        cx.notify();
    }

    /// The Not Signed In chip turned on or off (Added goes off: it's one or the other).
    pub fn pick_missing(&mut self, missing: bool, cx: &mut Context<Self>) {
        if self.missing == missing {
            return;
        }
        self.missing = missing;
        self.added = false;
        self.problem = None;
        self.read_now(cx);
        cx.notify();
    }

    /// Whether only the integrations still to sign in somewhere are shown (Not Signed In).
    pub fn missing_only(&self) -> bool {
        self.missing
    }

    /// All, or Clear Filter: every category, added or not.
    fn clear_filters(&mut self, cx: &mut Context<Self>) {
        if self.category.is_none() && !self.added && !self.missing {
            return;
        }
        self.category = None;
        self.added = false;
        self.missing = false;
        self.read_now(cx);
        cx.notify();
    }

    fn area(&self) -> Option<&MarketArea> {
        match &self.market {
            Reading::Ready(market) => market.area(self.section.id()),
            _ => None,
        }
    }

    /// An app as the Apps area lists it (its logo, its state), wherever it's named.
    fn app_item(&self, id: &str) -> Option<&MarketItem> {
        match &self.market {
            Reading::Ready(market) => market.area("apps").and_then(|area| area.items.iter().find(|item| item.id == id)),
            _ => None,
        }
    }

    fn logo(&mut self, route: &str, cx: &mut Context<Self>) -> Logo {
        if let Some(logo) = self.logos.get(route) {
            return logo.clone();
        }
        self.logos.insert(route.to_owned(), Logo::Reading);
        let client = self.client.clone();
        let wanted = route.to_owned();
        let read = cx.background_executor().spawn(async move { client.marketplace_logo(&wanted).ok().and_then(|bytes| crate::pictures::small(bytes, 96)) });
        let route = route.to_owned();
        cx.spawn(async move |this, cx| {
            let image = read.await;
            this.update(cx, |this, cx| {
                this.logos.insert(route, image.map_or(Logo::None, Logo::Ready));
                cx.notify();
            })
            .ok();
        })
        .detach();
        Logo::Reading
    }

    /// Does `work` with the box, then `done` with what it answered.
    fn run<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(BoxClient) -> kuvo_box::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, kuvo_box::Result<T>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.working = true;
        self.sheet_problem = None;
        let client = self.client.clone();
        let task = cx.background_executor().spawn(async move { work(client) });
        #[cfg(feature = "stand-in")]
        let held = self.held_read.take();
        let reply = cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            #[cfg(feature = "stand-in")]
            if let Some(held) = held {
                let _ = held.recv().await;
            }
            this.update_in(cx, |this, window, cx| {
                this.working = false;
                done(this, result, window, cx);
                cx.notify();
            })
            .ok();
        });
        // Discard the callback with its form, even if the request has already gone out.
        match &mut self.sheet {
            Some(Sheet::Form(sheet)) => sheet.saving = Some(reply),
            Some(Sheet::Add(sheet)) => sheet.saving = Some(reply),
            _ => reply.detach(),
        }
        cx.notify();
    }

    fn close_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(Sheet::Add(sheet)) = &self.sheet {
            sheet.key.update(cx, |field,cx| field.set_text(String::new(),cx));
        }
        if let Some(Sheet::App(sheet)) = &self.sheet {
            // (A token still in its field goes with the sheet.)
            if let Some(field) = sheet.checklist.token_field.clone() {
                field.update(cx, |field, cx| field.set_text("", cx));
            }
            let (client, id) = (self.client.clone(), sheet.id.clone());
            if let Some(run) = &sheet.checklist.all {
                // (Going through the computers: stopped, with the page it was waiting on.)
                let attempt = run.attempt.clone();
                cx.background_executor().spawn(async move { client.sign_in_all(&id, kuvo_box::marketplace::SignInStep::Cancel { attempt: &attempt }) }).detach();
            } else if let Some(sign_in) = &sheet.sign_in {
                let attempt = sign_in.attempt.clone();
                cx.background_executor().spawn(async move { client.cancel_marketplace_sign_in(&id, &attempt) }).detach();
            }
        }
        self.sheet = None;
        self.sheet_problem = None;
        self.sheet_again = None;
        self.sheet_settle = None;
        self.following = None;
        self.confirming = None;
        self.working = false;
        cx.notify();
    }

    fn field(&self, field: &FormField, cx: &mut Context<Self>) -> Entity<TextField> {
        let placeholder = field.placeholder.clone().unwrap_or_default();
        let lines = field.kind.as_deref() == Some("lines");
        let masked = field.kind.as_deref() == Some("password");
        let (min, max) = if field.mono { (6, 14) } else { (3, 5) };
        let value = field.value.clone().unwrap_or_default();
        cx.new(|cx| {
            let mut text = TextField::new(cx).in_frame().placeholder(placeholder);
            if lines {
                text = text.multi_line(min, max).markdown();
            }
            if masked {
                text = text.masked();
            }
            if !value.is_empty() {
                text.set_text(value, cx);
            }
            text
        })
    }

    fn fields_of(&self, form: &MarketForm, cx: &mut Context<Self>) -> Vec<(FormField, Entity<TextField>)> {
        form.fields.iter().filter(|field| field.choices.is_empty()).map(|field| (field.clone(), self.field(field, cx))).collect()
    }

    fn open_form(&mut self, form: MarketForm, target: FormFor, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.fields_of(&form, cx);
        let picked = form.fields.iter().filter_map(|field| field.choices.first().map(|choice| (field.id.clone(), choice.id.clone()))).collect();
        let first = fields.first().map(|(_, field)| field.clone());
        self.sheet = Some(Sheet::Form(FormSheet { form, fields, picked, target, saving: None }));
        self.sheet_problem = None;
        self.focus_sheet(first, window, cx);
    }

    fn focus_sheet(&self, field: Option<Entity<TextField>>, window: &mut Window, cx: &mut Context<Self>) {
        match field {
            Some(field) => window.focus(&field.read(cx).focus_handle(cx), cx),
            None => window.focus(&self.sheet_focus, cx),
        }
        cx.notify();
    }

    // ---- Add Integration ----

    /// The setup's computers, as the box said them.
    fn computers(&self) -> Vec<MarketComputer> {
        match &self.market {
            Reading::Ready(market) => market.computers.clone(),
            _ => Vec::new(),
        }
    }

    /// Add Integration: one field for a link or a command.
    pub fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.add_action().filter(|action| action.enabled).and_then(|action| action.form.as_ref()) else { return };
        let Some(input_field) = form.fields.first() else { return };
        let words = AddWords { title: form.title.clone(), label: input_field.title.clone(), submit: form.submit.clone() };
        let input = cx.new(|cx| TextField::new(cx).in_frame().submits_on_enter(true).placeholder("https://… or npx …"));
        let name = cx.new(|cx| TextField::new(cx).in_frame().submits_on_enter(true));
        let key = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Paste your API key").masked().without_history().submits_on_enter(true));
        let key_name = cx.new(|cx| TextField::new(cx).in_frame().submits_on_enter(true));
        let header = cx.new(|cx| TextField::new(cx).in_frame().placeholder("For example X-API-Key"));
        cx.subscribe_in(&key, window, |this, key, event: &TextFieldEvent, window, cx| {
            let Some(Sheet::Add(sheet)) = &mut this.sheet else { return };
            if key != &sheet.key || sheet.chosen.is_some() { return; }
            match event {
                TextFieldEvent::Changed => {
                    sheet.saving = None;
                    this.working = false;
                    this.sheet_problem = None;
                    sheet.header_problem = None;
                    if key.read(cx).text().is_empty() {
                        sheet.clear_key(cx);
                    } else if sheet.key_name.read(cx).text().is_empty() {
                        let name = sheet.name.read(cx).text().to_owned();
                        sheet.key_name.update(cx, |field, cx| field.set_text(name, cx));
                    }
                    cx.notify();
                }
                TextFieldEvent::Submit(_) => this.add_integration(window, cx),
                TextFieldEvent::Cancel => {}
            }
        }).detach();
        let typed = cx.subscribe_in(&input, window, |this, _, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Changed => {
                if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                    sheet.suggested_taken = None;
                    // Neither a reply nor any header or variable belongs to a new destination.
                    sheet.saving = None;
                    this.working = false;
                    sheet.clear_key(cx);
                    if !sheet.key.read(cx).text().is_empty() {
                        sheet.key.update(cx, |field, cx| field.set_text("", cx));
                    }
                    sheet.suggestion = None;
                    sheet.host = None;
                    sheet.needs_key = false;
                    this.sheet_problem = None;
                    cx.notify();
                }
                this.check_soon(cx);
            }
            TextFieldEvent::Submit(_) => this.add_integration(window, cx),
            TextFieldEvent::Cancel => {}
        });
        cx.subscribe_in(&name, window, |this, field, event: &TextFieldEvent, window, cx| match event {
            // (A name of your own is asked about too: it may be taken on that computer.)
            TextFieldEvent::Changed => {
                let typed = field.read(cx).text().trim().to_owned();
                let Some(Sheet::Add(sheet)) = &mut this.sheet else { return };
                if typed != sheet.suggested {
                    this.check_soon(cx);
                } else if let Some(taken) = sheet.suggested_taken {
                    // (Back to the name suggested: whether it's taken, as the box said for it; a
                    // check on its way for a name typed before is let go.)
                    sheet.name_taken = taken;
                    sheet.asked += 1;
                    sheet.checking = None;
                    cx.notify();
                } else {
                    // (Not asked about where it would go now.)
                    this.check_soon(cx);
                }
            }
            TextFieldEvent::Submit(_) => this.add_integration(window, cx),
            TextFieldEvent::Cancel => {}
        })
        .detach();
        let computer = self.computers().into_iter().find(|computer| computer.here).map(|computer| computer.key);
        self.sheet = Some(Sheet::Add(AddSheet {
            key, key_name, header, custom_header: false, header_problem: None, saving: None, needs_key: false, host: None, suggestion: None, chosen: None,
            input: input.clone(),
            name,
            suggested: String::new(),
            kind: None,
            check_problem: None,
            name_taken: false,
            suggested_taken: None,
            words,
            computer,
            advanced: false,
            pairs: Vec::new(),
            codemode: false,
            asked: 0,
            checking: None,
            _typed: typed,
        }));
        self.sheet_problem = None;
        self.focus_sheet(Some(input), window, cx);
    }

    /// What's typed, as the add sends it (`check`: to ask what the box makes of it).
    fn add_request(&self, cx: &App) -> Option<AddIntegration> {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return None };
        let pairs = || -> std::collections::BTreeMap<String, String> {
            sheet
                .pairs
                .iter()
                .map(|(key, value)| (key.read(cx).text().trim().to_owned(), value.read(cx).text().trim().to_owned()))
                .filter(|(key, _)| !key.is_empty())
                .collect()
        };
        let kind = sheet.kind();
        Some(AddIntegration {
            key: None,
            input: sheet.input.read(cx).text().trim().to_owned(),
            title: sheet.name.read(cx).text().trim().to_owned(),
            computer: sheet.computer.clone(),
            headers: if kind == Some("web") { pairs() } else { Default::default() },
            environment: if kind == Some("local") { pairs() } else { Default::default() },
            codemode: sheet.codemode,
            sign_in_all: self.signs_in_everywhere(),
        })
    }

    /// Asks the box what's typed is, a moment after typing stops (at once in tests and shots).
    fn check_soon(&mut self, cx: &mut Context<Self>) {
        let live = self.live;
        let Some(Sheet::Add(sheet)) = &mut self.sheet else { return };
        sheet.asked += 1;
        let asked = sheet.asked;
        sheet.checking = Some(cx.spawn(async move |this, cx| {
            if live {
                cx.background_executor().timer(Duration::from_millis(300)).await;
            }
            this.update(cx, |this, cx| this.check(asked, cx)).ok();
        }));
    }

    fn check(&mut self, asked: usize, cx: &mut Context<Self>) {
        let Some(mut add) = self.add_request(cx) else { return };
        if add.input.is_empty() {
            if let Some(Sheet::Add(sheet)) = &mut self.sheet {
                sheet.kind = None;
                sheet.check_problem = None;
                sheet.name_taken = false;
            }
            cx.notify();
            return;
        }
        // (Asked without the name it suggested, so it suggests one again for what's typed now.)
        if matches!(&self.sheet, Some(Sheet::Add(sheet)) if add.title == sheet.suggested) {
            add.title.clear();
        }
        // (A name of your own comes back as it went: not a suggestion.)
        let named = !add.title.is_empty();
        let client = self.client.clone();
        let read = cx.background_executor().spawn(async move { client.add_integration(&add, true) });
        let task = cx.spawn(async move |this, cx| {
            let checked = read.await;
            this.update(cx, |this, cx| {
                let Some(Sheet::Add(sheet)) = &mut this.sheet else { return };
                if sheet.asked != asked {
                    return;
                }
                match checked {
                    Ok(checked) => {
                        let suggested = checked.title.clone().filter(|_| !named).unwrap_or_default();
                        let typed = sheet.name.read(cx).text().trim().to_owned();
                        if !suggested.is_empty() && (typed.is_empty() || typed == sheet.suggested) {
                            sheet.name.update(cx, |field, cx| field.set_text(suggested.clone(), cx));
                            sheet.suggested = suggested;
                        }
                        if sheet.kind.as_ref().is_some_and(|kind| *kind != checked.kind) {
                            // (Headers and variables aren't each other's.)
                            sheet.pairs.clear();
                        }
                        sheet.host = checked.host.filter(|_| checked.key_supported);
                        sheet.suggestion = checked.suggested_key;
                        sheet.kind = Some(checked.kind);
                        sheet.check_problem = None;
                        sheet.name_taken = checked.name_taken;
                        if !named {
                            sheet.suggested_taken = Some(checked.name_taken);
                        }
                    }
                    Err(error) => {
                        sheet.check_problem = Some(kuvo_box::accounts::said(&error));
                        sheet.name_taken = false;
                    }
                }
                cx.notify();
            })
            .ok();
        });
        if let Some(Sheet::Add(sheet)) = &mut self.sheet {
            sheet.checking = Some(task);
        }
    }

    /// Where a command runs, picked: asked again there.
    fn pick_computer(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(Sheet::Add(sheet)) = &mut self.sheet else { return };
        if sheet.computer.as_deref() == Some(key.as_str()) {
            return;
        }
        sheet.computer = Some(key);
        sheet.saving = None;
        self.working = false;
        sheet.pairs.clear();
        sheet.suggested_taken = None;
        sheet.asked += 1;
        let asked = sheet.asked;
        self.check(asked, cx);
        cx.notify();
    }

    fn add_pair(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return };
        let (key, value) = if sheet.kind() == Some("local") { ("API_KEY", "Value") } else { ("Header name", "Value") };
        let key = cx.new(|cx| TextField::new(cx).in_frame().placeholder(key));
        let value = cx.new(|cx| TextField::new(cx).in_frame().placeholder(value));
        if let Some(Sheet::Add(sheet)) = &mut self.sheet {
            sheet.pairs.push((key.clone(), value));
        }
        window.focus(&key.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// Adds what's typed: a link for every computer (its sign-in opened where it asks for one), or a
    /// command on the computer picked.
    fn add_integration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (Not under a name the box said is taken: Enter waits as Add does.)
        if self.working || matches!(&self.sheet, Some(Sheet::Add(sheet)) if sheet.name_taken) {
            return;
        }
        let Some(mut add) = self.add_request(cx) else { return };
        let Some(Sheet::Add(sheet)) = &self.sheet else { return };
        if sheet.missing_key(cx) { return; }
        let pasted = sheet.key.read(cx).text();
        if sheet.host.is_some() && (sheet.chosen.is_some() || !pasted.is_empty()) {
            let header = sheet.header.read(cx).text().trim().to_owned();
            let mut key = serde_json::json!({});
            if !header.is_empty() {
                key["header"] = serde_json::json!(header);
                key["bearer"] = serde_json::json!(false);
            }
            if let Some(item) = &sheet.chosen {
                key["item"] = serde_json::json!(item.id);
                key["changed"] = serde_json::json!(item.changed);
            } else {
                key["value"] = serde_json::json!(pasted);
                key["name"] = serde_json::json!(sheet.key_name.read(cx).text());
            }
            add.key = Some(key);
        }
        if add.input.is_empty() {
            return;
        }
        if let Some(Sheet::Add(sheet)) = &mut self.sheet {
            // Keep the controls available to correct, but show only the latest refusal.
            sheet.header_problem = None;
        }
        self.run(
            move |client| client.add_integration(&add, false),
            |this, added, window, cx| match added {
                Ok(added) if added.saved_key.is_some() && added.enable_error.is_none() => {
                    if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                        sheet.chosen = added.saved_key;
                        sheet.key.update(cx, |field,cx| field.set_text(String::new(),cx));
                        this.sheet_problem = Some("The key is in the Vault. Check the integration and try again.".into());
                        cx.notify();
                    }
                }
                Ok(added) if added.needs_key => {
                    if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                        sheet.needs_key = true;
                        sheet.host = added.host;
                        sheet.kind = Some("web".into());
                        window.focus(&sheet.key.read(cx).focus_handle(cx),cx);
                        cx.notify();
                    }
                }
                Ok(added) => {
                    this.close_sheet(cx);
                    this.read_now(cx);
                    if let Some(why) = added.sign_in_error.as_ref().or(added.enable_error.as_ref()) {
                        this.problem = Some(why.clone());
                    }
                    // (Where each computer signs in on its own: the sheet of its computers, to sign in on
                    // all of them from; one that asks for nothing shows none.)
                    if let (Some(id), true) = (added.id.clone().filter(|_| added.kind == "web"), this.signs_in_everywhere()) {
                        this.open_app(&id, None, window, cx);
                        if let Some(Sheet::App(sheet)) = &mut this.sheet {
                            sheet.checklist.just_added = true;
                        }
                    } else if let (Some(id), Some(sign_in)) = (added.id.clone(), added.sign_in.clone()) {
                        this.open_app(&id, None, window, cx);
                        kuvo_ui::links::open(&sign_in.opens, kuvo_ui::links::Place::SignIn, cx);
                        this.follow_sign_in(sign_in, window, cx);
                    }
                }
                Err(error) => {
                    let header_needed = error.refusal().and_then(|refusal| refusal.reason.as_deref()) == Some("headerNeeded");
                    if header_needed && let Some(Sheet::Add(sheet)) = &mut this.sheet {
                        sheet.custom_header = true;
                        sheet.header_problem = Some(kuvo_box::accounts::said(&error));
                        this.sheet_problem = None;
                        window.focus(&sheet.header.read(cx).focus_handle(cx), cx);
                        cx.notify();
                    } else {
                        this.sheet_problem = Some(kuvo_box::accounts::said(&error));
                    }
                }
            },
            window,
            cx,
        );
    }

    // ---- Apps ----

    fn open_app(&mut self, id: &str, then: Option<Box<Sheet>>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_app_on(id, then, None, window, cx);
    }

    fn open_app_on(&mut self, id: &str, then: Option<Box<Sheet>>, focus: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let callback = cx.new(|cx| TextField::new(cx).in_frame().placeholder("http://localhost:…"));
        // (A new sheet starts at its top.)
        self.sheet_scroll.set_offset(gpui::point(px(0.), px(0.)));
        let checklist = sign_ins::Checklist { reveal: std::rc::Rc::new(std::cell::Cell::new(focus.is_some())), ..Default::default() };
        self.sheet_again = None;
        self.sheet_settle = None;
        self.sheet = Some(Sheet::App(AppSheet { id: id.to_owned(), details: Reading::NotYet, fields: Vec::new(), sign_in: None, callback, then, checklist, focus: focus.clone() }));
        self.sheet_problem = None;
        let wanted = id.to_owned();
        let (asked, asked_on) = (wanted.clone(), focus.clone());
        self.run(
            move |client| client.marketplace_app_on(&wanted, focus.as_deref()),
            move |this, read, window, cx| {
                // (Closed, or opened for another integration or computer meanwhile: not this sheet's.)
                if !this.still_on(&asked, asked_on.as_deref()) {
                    return;
                }
                let fields = match &read {
                    Ok(details) => details.form.as_ref().map(|form| this.fields_of(form, cx)).unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                let first = fields.first().map(|(_, field)| field.clone());
                // (Not in a list the box has confirmed yet: read again, as it says, till it's known.)
                let again = read.as_ref().ok().and_then(|details| details.read_again_in);
                if let Some(Sheet::App(sheet)) = &mut this.sheet {
                    sheet.details = match read {
                        Ok(details) => Reading::Ready(details),
                        Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
                    };
                    sheet.fields = fields;
                }
                this.read_app_again(again, cx);
                this.focus_sheet(first, window, cx);
                this.details_read(window, cx);
            },
            window,
            cx,
        );
        window.focus(&self.sheet_focus, cx);
    }

    /// Reads the open integration's sheet again after `ms`, in place (no Loading… between), while
    /// the box is still checking whether it's added or a computer is still settling; then as it
    /// says next. While the same rows stay waiting, the wait doubles up to 30 s, and after two
    /// minutes without a change it waits for the sheet to be opened again.
    fn read_app_again(&mut self, ms: Option<u64>, cx: &mut Context<Self>) {
        let Some(ms) = ms else {
            self.sheet_again = None;
            self.sheet_settle = None;
            return;
        };
        let pending = self.sheet_item().map(settling_rows).unwrap_or_default();
        let wait = if pending.is_empty() {
            self.sheet_settle = None;
            Duration::from_millis(ms.clamp(500, 30_000))
        } else if self.sheet_settle.as_ref().is_some_and(|state| state.pending == pending) {
            let state = self.sheet_settle.as_mut().expect("checked above");
            if state.waited >= SETTLE_FOR {
                self.sheet_again = None;
                return;
            }
            let wait = state.delay.min(SETTLE_MOST).max(Duration::from_millis(500));
            state.waited += wait;
            state.delay = (wait * 2).min(SETTLE_MOST);
            wait
        } else {
            let first = Duration::from_millis(ms).max(Duration::from_millis(500)).min(SETTLE_MOST);
            self.sheet_settle = Some(Settle { pending, delay: (first * 2).min(SETTLE_MOST), waited: first });
            first
        };
        let Some(Sheet::App(sheet)) = &self.sheet else {
            self.sheet_again = None;
            return;
        };
        let (id, focus, client) = (sheet.id.clone(), sheet.focus.clone(), self.client.clone());
        self.sheet_again = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let (wanted, on) = (id.clone(), focus.clone());
            let read = cx.background_executor().spawn(async move { client.marketplace_app_on(&wanted, on.as_deref()) }).await;
            this.update(cx, |this, cx| {
                if !this.still_on(&id, focus.as_deref()) {
                    return;
                }
                // (What it said stays while it can't say more; it's asked again.)
                let Ok(details) = read else { return this.read_app_again(Some(ms), cx) };
                let again = details.read_again_in;
                let fresh = details.form.as_ref().map(|form| this.fields_of(form, cx)).unwrap_or_default();
                if let Some(Sheet::App(sheet)) = &mut this.sheet {
                    if sheet.fields.is_empty() {
                        sheet.fields = fresh;
                    }
                    sheet.details = Reading::Ready(details);
                }
                this.read_app_again(again, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// What the app sheet's button does: add it where it isn't yet, then connect (with the token
    /// typed, or a sign-in in the browser), or reconnect, disconnect or remove it.
    fn app_action(&mut self, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let Reading::Ready(details) = &sheet.details else { return };
        let id = sheet.id.clone();
        let token = sheet.fields.iter().find(|(field, _)| field.id == "token").map(|(_, field)| field.read(cx).text().trim().to_owned());
        let installed = details.item.installed;
        let auth = details.auth.clone().unwrap_or_default();
        match action {
            "add" | "connect" => self.run(
                move |client| {
                    // (Added already, where this sheet was read before it arrived: opened again as it
                    // is, never signed in a second time.)
                    if !installed && client.add_marketplace_app(&id)?["alreadyAdded"] == true {
                        return Ok(Connected::Done { connection: None });
                    }
                    if auth == "open" {
                        return Ok(Connected::Done { connection: Some("ready".into()) });
                    }
                    client.connect_marketplace_app(&id, token.as_deref().filter(|token| !token.is_empty()))
                },
                |this, connected, window, cx| match connected {
                    Ok(Connected::SignIn(sign_in)) => {
                        kuvo_ui::links::open(&sign_in.opens, kuvo_ui::links::Place::SignIn, cx);
                        this.follow_sign_in(sign_in, window, cx);
                        this.read_now(cx);
                    }
                    Ok(Connected::Done { connection }) if connection.as_deref() == Some("ready") => this.connected(window, cx),
                    Ok(Connected::Done { .. }) => {
                        this.read_now(cx);
                        if let Some(Sheet::App(sheet)) = &this.sheet {
                            let id = sheet.id.clone();
                            let then = None;
                            this.reopen_app(&id, then, window, cx);
                        }
                    }
                    Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                },
                window,
                cx,
            ),
            "disconnect" => self.run(move |client| client.disconnect_marketplace_app(&id), |this, done, window, cx| this.after_app(done, window, cx), window, cx),
            "remove" => self.run(
                move |client| client.remove_marketplace_app(&id),
                |this, done, _, cx| match done {
                    Ok(_) => {
                        this.close_sheet(cx);
                        this.read_now(cx);
                    }
                    Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                },
                window,
                cx,
            ),
            _ => {}
        }
    }

    fn reopen_app(&mut self, id: &str, then: Option<Box<Sheet>>, window: &mut Window, cx: &mut Context<Self>) {
        let (then, focus) = match self.sheet.take() {
            Some(Sheet::App(sheet)) => (then.or(sheet.then), sheet.focus),
            other => {
                self.sheet = other;
                (then, None)
            }
        };
        self.open_app_on(id, then, focus, window, cx);
    }

    fn after_app(&mut self, done: kuvo_box::Result<serde_json::Value>, window: &mut Window, cx: &mut Context<Self>) {
        match done {
            Ok(_) => {
                self.read_now(cx);
                if let Some(Sheet::App(sheet)) = &self.sheet {
                    let id = sheet.id.clone();
                    self.reopen_app(&id, None, window, cx);
                }
            }
            Err(error) => self.sheet_problem = Some(kuvo_box::accounts::said(&error)),
        }
    }

    /// Connected: back to the Add sheet it came from (its options read again), or closed.
    fn connected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.following = None;
        self.read_now(cx);
        // (Where the box keeps each computer's sign-in, the sheet stays: this computer's row says
        // it's signed in, and the others are still to do.)
        if self.keeps_sign_ins()
            && let Some(Sheet::App(sheet)) = &mut self.sheet
            && sheet.then.is_none()
        {
            sheet.sign_in = None;
            sheet.checklist.signing_on = None;
            // (An integration that asks for no sign-in has no computers to show: closed as before.)
            sheet.checklist.close_if_plain = true;
            self.reread_app(cx);
            return;
        }
        let then = match self.sheet.take() {
            Some(Sheet::App(sheet)) => sheet.then,
            _ => None,
        };
        match then.map(|sheet| *sheet) {
            Some(Sheet::Agent(agent)) => {
                let computer = agent.computer.clone();
                self.sheet = Some(Sheet::Agent(agent));
                if let Some(computer) = computer {
                    self.read_options(computer, window, cx);
                }
            }
            _ => self.close_sheet(cx),
        }
        cx.notify();
    }

    /// Follows a sign-in in the browser until the box says it's done (or the sheet closes).
    fn follow_sign_in(&mut self, sign_in: SignIn, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        sheet.sign_in = Some(sign_in.clone());
        let id = sheet.id.clone();
        let client = self.client.clone();
        self.following = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                let (client, id, attempt) = (client.clone(), id.clone(), sign_in.attempt.clone());
                let state = cx.background_executor().spawn(async move { client.marketplace_sign_in(&id, &attempt) }).await;
                let finished = this
                    .update_in(cx, |this, window, cx| match state {
                        Ok(state) if state.state == "connected" => {
                            this.connected(window, cx);
                            true
                        }
                        Ok(_) => false,
                        Err(error) => {
                            this.sheet_problem = Some(kuvo_box::accounts::said(&error));
                            if this.keeps_sign_ins()
                                && let Some(Sheet::App(sheet)) = &mut this.sheet
                            {
                                // (The service refused: the row says so, and can be tried again.)
                                sheet.sign_in = None;
                                sheet.checklist.signing_on = None;
                                this.reread_app(cx);
                            }
                            cx.notify();
                            true
                        }
                    })
                    .unwrap_or(true);
                if finished {
                    break;
                }
            }
        }));
    }

    /// Finishes a sign-in done in this Mac's browser for another computer, with the address it
    /// ended on.
    fn finish_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let Some(sign_in) = &sheet.sign_in else { return };
        let (id, attempt) = (sheet.id.clone(), sign_in.attempt.clone());
        let address = sheet.callback.read(cx).text().trim().to_owned();
        self.run(
            move |client| client.finish_marketplace_sign_in(&id, &attempt, &address),
            |this, done, window, cx| match done {
                Ok(_) => this.finished_here(window, cx),
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    // ---- Agents ----

    fn open_agent(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| TextField::new(cx).in_frame());
        self.sheet = Some(Sheet::Agent(AgentSheet {
            id: id.to_owned(),
            details: Reading::NotYet,
            computer: None,
            options: Reading::NotYet,
            model: None,
            on: HashSet::new(),
            name,
            request: new_request(),
        }));
        self.sheet_problem = None;
        let wanted = id.to_owned();
        self.run(
            move |client| client.marketplace_agent(&wanted),
            |this, read, window, cx| {
                let Some(Sheet::Agent(sheet)) = &mut this.sheet else { return };
                match read {
                    Ok(details) => {
                        let title = details.item.title.clone();
                        sheet.name.update(cx, |field, cx| field.set_text(title, cx));
                        let computer = details.computers.iter().find(|computer| computer.here).or(details.computers.first()).map(|computer| computer.key.clone());
                        sheet.details = Reading::Ready(details);
                        if let Some(computer) = computer {
                            this.read_options(computer, window, cx);
                        }
                    }
                    Err(error) => sheet.details = Reading::Failed(kuvo_box::accounts::said(&error)),
                }
            },
            window,
            cx,
        );
        window.focus(&self.sheet_focus, cx);
    }

    fn read_options(&mut self, computer: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Agent(sheet)) = &mut self.sheet else { return };
        sheet.computer = Some(computer.clone());
        sheet.options = Reading::NotYet;
        let id = sheet.id.clone();
        self.run(
            move |client| client.agent_options(&id, &computer),
            |this, read, _, _| {
                let Some(Sheet::Agent(sheet)) = &mut this.sheet else { return };
                match read {
                    Ok(options) => {
                        // The model the box suggests, unless one's picked that's still offered.
                        let offered = |model: &ModelRef| options.offered.models.iter().any(|each| each.is_offered() && each.is(model));
                        if !sheet.model.as_ref().is_some_and(offered) {
                            sheet.model = options.offered.starting.clone().flatten().filter(offered).or_else(|| options.offered.models.iter().find(|model| model.is_offered()).map(|model| model.reference()));
                        }
                        sheet.on.retain(|id| options.routines.iter().any(|routine| &routine.id == id));
                        sheet.options = Reading::Ready(options);
                    }
                    Err(error) => sheet.options = Reading::Failed(kuvo_box::accounts::said(&error)),
                }
            },
            window,
            cx,
        );
    }

    /// The one model picker (#975) for the agent's sheet: its computer's models, the one picked
    /// marked; a pick is the agent's model.
    fn agent_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<crate::model_picker::ModelPicker>> {
        let Some(Sheet::Agent(sheet)) = &self.sheet else { return None };
        let Reading::Ready(options) = &sheet.options else { return None };
        let (offered, current, client) = (options.offered.clone(), sheet.model.clone(), self.client.clone());
        let (view, kept) = (cx.entity().downgrade(), cx.entity().downgrade());
        let catalog = Arc::new(crate::model_picker::Catalog::new(&offered, |_| true));
        let catalog_states = offered.catalog_states();
        Some(cx.new(|cx| {
            crate::model_picker::ModelPicker::new(
                catalog,
                offered.starred.clone(),
                current,
                Some(client),
                Rc::new(move |picked, _, cx| {
                    let Some(picked) = picked else { return };
                    view.update(cx, |this, cx| {
                        if let Some(Sheet::Agent(sheet)) = &mut this.sheet {
                            sheet.model = Some(picked);
                            cx.notify();
                        }
                    })
                    .ok();
                }),
                window,
                cx,
            )
            .on_starred(Rc::new(move |starred, cx| {
                kept.update(cx, |this, _| {
                    if let Some(Sheet::Agent(sheet)) = &mut this.sheet
                        && let Reading::Ready(options) = &mut sheet.options
                    {
                        options.offered.starred = Some(starred);
                    }
                })
                .ok();
            }))
            .catalog_states(catalog_states)
        }))
    }

    /// Opens the agent's model picker, as a click on its model does (shots).
    pub fn open_agent_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.agent_model_picker(window, cx) {
            self.model_menu.open(picker, window, cx);
            cx.notify();
        }
    }

    fn add_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Agent(sheet)) = &self.sheet else { return };
        let (Reading::Ready(details), Some(computer), Some(model)) = (&sheet.details, &sheet.computer, &sheet.model) else { return };
        let add = AddAgent {
            computer: computer.clone(),
            model: ModelRef { variant: None, ..model.clone() },
            version: details.item.version.clone().unwrap_or_default(),
            name: sheet.name.read(cx).text().trim().to_owned(),
            routines: details.item.routines.iter().filter(|routine| sheet.on.contains(&routine.id)).map(|routine| routine.id.clone()).collect(),
            request: sheet.request.clone(),
        };
        let here = details.computers.iter().any(|each| each.here && &each.key == computer);
        let id = sheet.id.clone();
        self.run(
            move |client| client.add_marketplace_agent(&id, &add),
            move |this, made, _, cx| match made {
                Ok(made) => {
                    this.close_sheet(cx);
                    this.read_now(cx);
                    if here {
                        cx.emit(BotMade { bot: made.bot.id.clone(), session: made.bot.session.clone() });
                    }
                }
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    // ---- Skills ----

    fn open_skill(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sheet = Some(Sheet::Skill(SkillSheet { id: id.to_owned(), details: Reading::NotYet, file: 0 }));
        self.sheet_problem = None;
        let wanted = id.to_owned();
        self.run(
            move |client| client.marketplace_skill(&wanted),
            |this, read, _, _| {
                if let Some(Sheet::Skill(sheet)) = &mut this.sheet {
                    sheet.details = match read {
                        Ok(details) => Reading::Ready(details),
                        Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
                    };
                }
            },
            window,
            cx,
        );
        window.focus(&self.sheet_focus, cx);
    }

    /// A skill with a newer version: what changed, shown before Update installs it.
    fn open_update(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sheet = Some(Sheet::Update(UpdateSheet { id: id.to_owned(), details: Reading::NotYet, picked: 0 }));
        self.sheet_problem = None;
        let wanted = id.to_owned();
        self.run(
            move |client| client.marketplace_skill(&wanted),
            |this, read, _, _| {
                if let Some(Sheet::Update(sheet)) = &mut this.sheet {
                    sheet.details = match read {
                        Ok(details) => Reading::Ready(details),
                        Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
                    };
                    if let Reading::Ready(details) = &sheet.details
                        && let Some(available) = &details.available
                    {
                        sheet.picked = available.changes.iter().position(|change| change.path.eq_ignore_ascii_case("SKILL.md")).unwrap_or(0);
                    }
                }
            },
            window,
            cx,
        );
        window.focus(&self.sheet_focus, cx);
    }

    /// Installs the newer version the update sheet showed: a GitHub skill's staged preview, or
    /// the catalog's offered version.
    fn confirm_skill_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Update(sheet)) = &self.sheet else { return };
        let Reading::Ready(details) = &sheet.details else { return };
        let Some(available) = details.available.clone() else { return };
        let (id, revision, source) = (sheet.id.clone(), details.revision.clone(), details.item.source.is_some());
        if source {
            let Some(preview) = available.preview.clone() else {
                self.sheet_problem = Some("Preview the skill again first.".into());
                cx.notify();
                return;
            };
            self.run(
                move |client| client.install_skill(&preview, revision.as_deref()),
                |this, done, _, cx| this.after_skill(done, cx),
                window,
                cx,
            );
        } else {
            self.run(
                move |client| client.add_catalog_skill(&id, &available, revision.as_deref()),
                |this, done, _, cx| this.after_skill(done, cx),
                window,
                cx,
            );
        }
    }

    /// A skill's preview from a GitHub link or a folder, read by the box, shown before installing.
    fn preview_from(&mut self, from: String, window: &mut Window, cx: &mut Context<Self>) {
        self.sheet = Some(Sheet::Preview(PreviewSheet { source: PreviewSource::Link(from.clone()), preview: Reading::NotYet, file: 0, was: None }));
        self.sheet_problem = None;
        let link = from.clone();
        self.run(
            move |client| client.preview_skill(&from),
            move |this, read, window, cx| match read {
                Err(error) => this.link_refused(link, kuvo_box::accounts::said(&error), window, cx),
                read => this.previewed(read, PreviewSource::Link(link), None),
            },
            window,
            cx,
        );
        window.focus(&self.sheet_focus, cx);
    }

    /// A link the box couldn't add a skill from goes back to the link's field, the link kept and
    /// the reason under it, to be changed; where there's no such field, the reason on its own.
    fn link_refused(&mut self, link: String, why: String, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.area().and_then(|area| area.actions.iter().find(|action| action.id != "create" && action.id != "custom" && action.form.is_some())).and_then(|action| action.form.clone());
        let Some(form) = form else {
            self.sheet = Some(Sheet::Preview(PreviewSheet { source: PreviewSource::Link(link), preview: Reading::Failed(why), file: 0, was: None }));
            return;
        };
        self.open_form(form, FormFor::Preview, window, cx);
        if let Some(Sheet::Form(sheet)) = &self.sheet
            && let Some((_, field)) = sheet.fields.first()
        {
            field.update(cx, |field, cx| field.set_text(link, cx));
        }
        self.sheet_problem = Some(why);
        cx.notify();
    }

    fn preview_update(&mut self, id: String, revision: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let source = PreviewSource::Update(id.clone());
        self.run(move |client| client.preview_skill_update(&id), move |this, read, _, _| this.previewed(read, source, revision), window, cx);
    }

    fn sheet_failure(&self, key: &'static str, why: String, cx: &mut Context<Self>) -> AnyElement {
        kuvo_ui::CouldntLoad::new(key, why)
            .on_retry(cx.listener(|this, _, window, cx| this.retry_sheet(window, cx)))
            .retrying(self.working)
            .into_any_element()
    }

    /// Retry only the read that failed. Keep the selected computer, any
    /// unfinished form and the revision the skill preview was based on.
    fn retry_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working { return; }
        match &self.sheet {
            Some(Sheet::App(sheet)) => self.reopen_app(&sheet.id.clone(), None, window, cx),
            Some(Sheet::Agent(sheet)) if matches!(sheet.options, Reading::Failed(_)) => {
                if let Some(key) = sheet.computer.clone() {
                    self.read_options(key, window, cx);
                }
            }
            Some(Sheet::Agent(sheet)) => self.open_agent(&sheet.id.clone(), window, cx),
            Some(Sheet::Skill(sheet)) => self.open_skill(&sheet.id.clone(), window, cx),
            Some(Sheet::Update(sheet)) => self.open_update(&sheet.id.clone(), window, cx),
            Some(Sheet::Preview(sheet)) => match sheet.source.clone() {
                PreviewSource::Link(link) => self.preview_from(link, window, cx),
                PreviewSource::Update(id) => self.preview_update(id, sheet.was.clone(), window, cx),
            },
            _ => {}
        }
    }

    fn previewed(&mut self, read: kuvo_box::Result<SkillPreview>, source: PreviewSource, was: Option<String>) {
        let preview = match read {
            Ok(preview) => Reading::Ready(preview),
            Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
        };
        self.sheet = Some(Sheet::Preview(PreviewSheet { source, preview, file: 0, was }));
    }

    fn skill_action(&mut self, action: &MarketAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Skill(sheet)) = &self.sheet else { return };
        let Reading::Ready(details) = &sheet.details else { return };
        let (id, revision) = (sheet.id.clone(), details.revision.clone());
        match action.id.as_str() {
            "add" => {
                let Some(available) = details.available.clone() else { return };
                self.run(move |client| client.add_catalog_skill(&id, &available, None), |this, done, _, cx| this.after_skill(done, cx), window, cx);
            }
            "remove" => self.run(move |client| client.remove_skill(&id, revision.as_deref()), |this, done, _, cx| this.after_skill(done, cx), window, cx),
            "edit" if self.writes_skills_on_a_page() => self.open_skill_editor(Some(id), window, cx),
            "edit" => {
                if let Some(form) = action.form.clone() {
                    self.open_form(form, FormFor::Edit { id, was: revision }, window, cx);
                }
            }
            "update-preview" => self.preview_update(id, revision, window, cx),
            _ => {}
        }
    }

    fn after_skill(&mut self, done: kuvo_box::Result<serde_json::Value>, cx: &mut Context<Self>) {
        match done {
            Ok(_) => {
                self.close_sheet(cx);
                self.read_now(cx);
            }
            Err(error) => self.sheet_problem = Some(kuvo_box::accounts::said(&error)),
        }
    }

    fn install_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Preview(PreviewSheet { preview: Reading::Ready(preview), was, .. })) = &self.sheet else { return };
        let (id, was) = (preview.preview.clone(), was.clone());
        self.run(
            move |client| client.install_skill(&id, was.as_deref()),
            |this, done, _, cx| {
                if done.is_ok() {
                    // (What was pasted to find it has done its work.)
                    this.search.update(cx, |field, cx| field.set_text("", cx));
                    this.words.clear();
                }
                this.after_skill(done, cx);
            },
            window,
            cx,
        );
    }

    fn switch_skill(&mut self, id: String, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        // (Shown switched at once; what the box says next is what stays.)
        if let Reading::Ready(market) = &mut self.market
            && let Some(item) = market.areas.iter_mut().flat_map(|area| area.items.iter_mut()).find(|item| item.id == id && item.enabled.is_some())
        {
            item.enabled = Some(on);
        }
        self.run(
            move |client| client.switch_skill(&id, on),
            |this, done, _, cx| {
                if let Err(error) = done {
                    this.problem = Some(kuvo_box::accounts::said(&error));
                }
                this.read_now(cx);
            },
            window,
            cx,
        );
    }

    fn page_action(&mut self, work: impl FnOnce(BoxClient) -> kuvo_box::Result<serde_json::Value> + Send + 'static, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        self.run(
            work,
            |this, done, _, cx| {
                if let Err(error) = done {
                    this.problem = Some(kuvo_box::accounts::said(&error));
                }
                this.read_now(cx);
            },
            window,
            cx,
        );
    }

    /// Older computers edit a skill in a sheet. Adopt changes only in untouched
    /// fields and wait for another Save before replacing a concurrent edit.
    fn refresh_edit(&mut self, revision: String, form: MarketForm, cx: &mut Context<Self>) {
        let Some(Sheet::Form(sheet)) = &mut self.sheet else { return };
        let FormFor::Edit { was, .. } = &mut sheet.target else { return };
        let (mut changed, mut kept) = (Vec::new(), Vec::new());
        for (opened, text) in &mut sheet.fields {
            let Some(now) = form.fields.iter().find(|f| f.id == opened.id) else { continue };
            if opened.value != now.value {
                changed.push(now.title.clone());
                if text.read(cx).text() == opened.value.as_deref().unwrap_or_default() {
                    text.update(cx, |text, cx| text.set_text(now.value.clone().unwrap_or_default(), cx));
                } else {
                    kept.push(now.title.clone());
                }
                *opened = now.clone();
            }
        }
        *was = Some(revision);
        sheet.form = form;
        self.sheet_problem = crate::settings::form::changed_words(&changed, &kept, true, true);
    }

    fn submit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Form(sheet)) = &self.sheet else { return };
        let mut values = serde_json::Map::new();
        for (field, text) in &sheet.fields {
            values.insert(field.id.clone(), serde_json::Value::String(text.read(cx).text().to_owned()));
        }
        for (id, picked) in &sheet.picked {
            values.insert(id.clone(), serde_json::Value::String(picked.clone()));
        }
        let text = |id: &str| values.get(id).and_then(|value| value.as_str()).unwrap_or_default().to_owned();
        match sheet.target.clone() {
            FormFor::Create => {
                let (name, description, instructions) = (text("name"), text("description"), text("instructions"));
                self.run(move |client| client.create_skill(&name, &description, &instructions), |this, done, _, cx| this.after_skill(done, cx), window, cx);
            }
            FormFor::Edit { id, was } => {
                let (description, instructions) = (text("description"), text("instructions"));
                self.run(
                    move |client| match client.edit_skill(&id, &description, &instructions, was.as_deref()) {
                        Err(error) if error.status() == Some(409) => {
                            let details = client.marketplace_skill(&id)?;
                            let edit = details.item.actions.into_iter().find(|a| a.id == "edit" && a.enabled);
                            match (details.revision, edit.and_then(|a| a.form)) {
                                (Some(revision), Some(form)) if Some(&revision) != was.as_ref() => Ok(Some((revision, form))),
                                _ => Err(error),
                            }
                        }
                        result => result.map(|_| None),
                    },
                    |this, done, _, cx| match done {
                        Ok(None) => {
                            this.close_sheet(cx);
                            this.read_now(cx);
                        }
                        Ok(Some((revision, form))) => this.refresh_edit(revision, form, cx),
                        Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                    },
                    window, cx,
                );
            }
            FormFor::Preview => {
                let from = values.values().next().and_then(|value| value.as_str()).unwrap_or_default().trim().to_owned();
                self.preview_from(from, window, cx);
            }
        }
    }

    /// What a row does when it's pressed: its sheet.
    fn open_item(&mut self, section: Section, item: &MarketItem, window: &mut Window, cx: &mut Context<Self>) {
        match section {
            Section::Apps => self.open_app(&item.id, None, window, cx),
            Section::Agents => self.open_agent(&item.id, window, cx),
            Section::Skills if item.origin.as_deref() != Some("found") || !item.actions.is_empty() => self.open_skill(&item.id, window, cx),
            Section::Skills => {}
        }
    }

    // ---- The sidebar ----

    pub fn sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let sections = Section::ALL.into_iter().map(|section| {
            let id = format!("market-section-{}", section.id());
            let row = NavRow::new(SharedString::from(id.clone()), self.section_label(section).to_owned())
                .selected(self.section == section)
                .icon(section.icon())
                .on_click(cx.listener(move |this, _, _, cx| this.pick_section(section, cx)));
            div().debug_selector(move || id.clone()).child(row)
        });
        div()
            .id("market-sidebar")
            .size_full()
            .px(px(10.))
            .py(space::S3)
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().pl(px(8.)).h(px(34.)).mb(space::S1).flex().items_center().text_role(TextRole::PaneTitle).text_color(c.text).child("Marketplace"))
            .children(sections)
            .into_any_element()
    }

    // ---- The page ----

    fn bot_starts(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let start = |key: &'static str, title: &'static str, words: &'static str, action: BotStart| {
            ListRow::new(key, title).selector(key).inset().tab_stop().description(words)
                .opens(cx.listener(move |_, _, _, cx| cx.emit(action)))
        };
        div().flex().flex_col()
            .child(start("market-new-bot", "New Bot", "Start from scratch and tell your bot what to do.", BotStart::New))
            .when(self.client.imports_bots(), |rows| rows
                .child(Divider::horizontal())
                .child(start("market-import-bots", "Bring Your Bots Over", "Import bots from another app on this computer.", BotStart::Import)))
    }

    fn action_buttons(&self, actions: Vec<MarketAction>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.section == Section::Apps {
            let Some(action) = self.add_action() else { return Vec::new() };
            return vec![
                Button::new("market-add-integration", action.title.clone())
                    .primary()
                    .disabled(!action.enabled)
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_add(window, cx)))
                    .into_any_element(),
            ];
        }
        let mut buttons: Vec<AnyElement> = actions
            .into_iter()
            .map(|action| {
                let id = action.id.clone();
                Button::new(SharedString::from(format!("market-action-{id}")), action.title.clone())
                    .icon(if id == "create" { IconName::Plus } else { IconName::Link })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if action.id == "create" && this.writes_skills_on_a_page() {
                            this.open_skill_editor(None, window, cx);
                        } else if let Some(form) = action.form.clone() {
                            let target = match action.id.as_str() {
                                "create" => FormFor::Create,
                                _ => FormFor::Preview,
                            };
                            this.open_form(form, target, window, cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        if self.section == Section::Skills && self.client.advertises(kuvo_box::marketplace::SKILL_IMPORT) {
            let at = buttons.len().saturating_sub(1);
            buttons.insert(
                at,
                Button::new("market-import", "Import from…")
                    .icon(IconName::Download)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_import(window, cx)))
                    .into_any_element(),
            );
        }
        buttons
    }

    /// Whether Search shows: once there's a list to narrow, and for Bots through every read after.
    fn searchable(&self) -> bool {
        match self.section {
            Section::Agents => self.bots_searchable,
            _ => self.area().is_some(),
        }
    }

    fn search_box(&self, cx: &mut Context<Self>) -> gpui::Div {
        // Only Skills handles links on Enter. The box sends one hint for all tabs.
        let hint = match (&self.section, &self.market) {
            (Section::Skills, Reading::Ready(market)) if !market.search_placeholder.is_empty() => market.search_placeholder.as_str(),
            _ => "Search",
        };
        if self.search.read(cx).placeholder_text() != hint {
            self.search.update(cx, |field, _| field.set_placeholder(hint.to_owned()));
        }
        div().flex_1().min_w_0().child(kuvo_ui::SearchField::new("market-search", &self.search).filled())
    }

    /// The page's top where the box lists each area as one: its title and line with its buttons on
    /// the right, Search, then the filter chips.
    fn header(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let empty_bots = self.section == Section::Agents && self.area().is_some_and(|area| area.count == 0);
        let (title, line, failed) = match (&self.market, self.area()) {
            (Reading::Ready(_), Some(area)) if empty_bots => (area.title.clone(), area.empty.clone(), false),
            (Reading::Ready(_), Some(area)) => (area.title.clone(), area.line.clone(), false),
            (Reading::Failed(why), _) => (self.section_label(self.section).to_owned(), why.clone(), true),
            _ => (self.section_label(self.section).to_owned(), "Loading…".to_owned(), false),
        };
        let stale = failed || self.unanswered();
        let area = self.area().cloned();
        let buttons = area.as_ref().map(|area| self.action_buttons(area.actions.clone(), cx)).unwrap_or_default();
        let importing = self.section == Section::Skills && self.client.advertises(kuvo_box::marketplace::SKILL_IMPORT);
        let top = div()
            .flex()
            .when(importing, |d| d.flex_wrap())
            .items_end()
            .justify_between()
            .gap(space::S4)
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().debug_selector(|| "market-title".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                    // (One that couldn't be read, or that the main computer didn't answer for,
                    // says so in the bar under it, with Try Again.)
                    .when(!stale, |d| d.child(div().debug_selector(|| "market-line".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(div().when(empty_bots, |d| d.debug_selector(|| "market-empty".into())).child(line.clone())))),
            )
            .child(div().flex().when(importing, |d| d.flex_wrap()).when(!importing, |d| d.flex_none()).items_center().gap(space::S2).children(buttons));
        let search = self.search_box(cx);
        let searchable = self.searchable();
        div()
            .flex()
            .flex_col()
            .gap(space::S3)
            .child(top)
            .when(self.section == Section::Agents, |d| d.child(self.bot_starts(cx)))
            .when(stale, |d| d.child(kuvo_ui::CouldntLoad::new("market-stale", line).on_retry(cx.listener(|this, _, _, cx| this.try_again(cx))).bar()))
            .when(searchable, |d| d.child(search))
            .when_some(area.filter(|_| !empty_bots), |d, area| d.child(self.chips(&area, cx)))
            .into_any_element()
    }

    /// The filters over the list, as pills: All, the box's counted filters (Added), then its
    /// categories, one at a time.
    fn chips(&self, area: &MarketArea, cx: &mut Context<Self>) -> AnyElement {
        let chip = |key: String, label: String, count: Option<usize>, on: bool| FilterChip::new(format!("market-chip-{key}"), label).count(count).on(on);
        let mut chips: Vec<AnyElement> =
            vec![chip("all".into(), "All".into(), Some(area.count), self.category.is_none() && !self.added && !self.missing).on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx))).into_any_element()];
        // (Added, then Not Signed In where the box offers it: something's still to sign in.)
        let toggles: Vec<MarketAction> = if self.section == Section::Apps { area.filters.iter().filter(|filter| matches!(filter.id.as_str(), "added" | "not-signed-in")).cloned().collect() } else { Vec::new() };
        for filter in toggles {
            let missing = filter.id == "not-signed-in";
            let on = if missing { self.missing } else { self.added };
            chips.push(
                chip(filter.id.clone(), filter.title.clone(), filter.count, on)
                    .on_click(cx.listener(move |this, _, _, cx| if missing { this.pick_missing(!on, cx) } else { this.pick_added(!on, cx) }))
                    .into_any_element(),
            );
        }
        if chips.len() > 1 && !area.categories.is_empty() {
            chips.push(Divider::vertical().mx(space::S1).into_any_element());
        }
        for category in &area.categories {
            let on = self.category.as_deref() == Some(category.title.as_str());
            let picked = (!on).then(|| category.title.clone());
            chips.push(chip(slug(&category.title), category.title.clone(), Some(category.count), on).on_click(cx.listener(move |this, _, _, cx| this.pick_category(picked.clone(), cx))).into_any_element());
        }
        div().debug_selector(|| "market-chips".into()).flex().flex_wrap().items_center().gap(space::S1_5).children(chips).into_any_element()
    }

    fn tile(&mut self, section: Section, item: &MarketItem, size: f32, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        if section == Section::Agents {
            return crate::bot_face::still_bot_face(&item.id, &item_look(item), px(size));
        }
        let frame = div().size(px(size)).flex_none().rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).overflow_hidden().flex().items_center().justify_center();
        if let Some(route) = item.logo.clone() {
            return match self.logo(&route, cx) {
                Logo::Ready(image) => {
                    let id = item.id.clone();
                    frame.bg(c.art.logo_plate).child(div().debug_selector(move || format!("market-logo-{id}")).size(px(size * 0.66)).child(img(image).size_full().object_fit(gpui::ObjectFit::Contain))).into_any_element()
                }
                _ => frame.into_any_element(),
            };
        }
        let icon = match (section, item.origin.as_deref()) {
            (Section::Apps, _) if item.is_local() => IconName::Terminal,
            (Section::Apps, _) => IconName::Globe,
            (_, Some("github")) => IconName::Branch,
            (_, Some("found")) => IconName::Folder,
            _ => IconName::Sparkle,
        };
        frame.child(Icon::new(icon).size(IconSize::Nav).color(c.icon_on)).into_any_element()
    }

    /// Words with the box's tone: good, quiet or busy (grey: nothing to do), failed (red), else a
    /// warning.
    fn status(&self, status: &kuvo_box::marketplace::Status, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (dot, words) = match status.tone.as_str() {
            "good" | "quiet" | "busy" => (c.text_faint, c.text_muted),
            "failed" => (c.danger, c.danger),
            _ => (c.warning, c.warning),
        };
        div()
            .flex_none()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(space::S1_5)
            .child(kuvo_ui::StatusDot::new(dot).size(kuvo_ui::DotSize::Small))
            .child(div().text_ui(TypeSize::Caption).text_color(words).child(status.words.clone()))
            .into_any_element()
    }

    fn row(&mut self, section: Section, item: &MarketItem, switch_title: &str, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let tile = self.tile(section, item, 34., cx);
        let id = item.id.clone();
        let update = (section == Section::Skills).then(|| item.actions.iter().find(|action| action.id == "update").cloned()).flatten();
        let update_button: Option<AnyElement> = update.map(|action| {
            let skill = item.id.clone();
            Button::new(SharedString::from(format!("market-update-{id}")), action.title)
                .size(ButtonSize::Small)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_update(&skill, window, cx);
                }))
                .into_any_element()
        });
        let regular: Option<AnyElement> = if let Some(signed) = item.signed_in.as_ref().filter(|signed| signed.action.is_some() || !signed.dots.is_empty() || signed.short.is_some()) {
            // (What's missing, as the box says it: a dot per computer and the button naming it.)
            Some(self.missing_trailing(item, signed, cx))
        } else if let Some(status) = &item.status {
            let key = format!("market-status-{id}");
            Some(div().debug_selector(move || key).child(self.status(status, cx)).into_any_element())
        } else if let Some(on) = item.enabled {
            let (skill, why) = (item.id.clone(), item.switch_why.clone());
            let tip: SharedString = why.clone().unwrap_or_else(|| switch_title.to_owned()).into();
            Some(div()
                .id(SharedString::from(format!("market-switch-{id}")))
                .debug_selector({
                    let id = id.clone();
                    move || format!("market-switch-{id}")
                })
                .flex_none()
                .tooltip(move |_, cx| Tooltip::new(tip.clone()).build(cx))
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Switch::new(SharedString::from(format!("market-switch-control-{id}")), on).disabled(why.is_some()).on_change({
                    let view = cx.entity().downgrade();
                    move |on, window, cx| {
                        view.update(cx, |this, cx| this.switch_skill(skill.clone(), on, window, cx)).ok();
                    }
                }))
                .into_any_element())
        } else if let Some(action) = item.actions.iter().find(|action| action.id != "update") {
            let item = item.clone();
            Some(Button::new(SharedString::from(format!("market-button-{id}")), action.title.clone())
                .size(ButtonSize::Small)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_item(section, &item, window, cx);
                }))
                .into_any_element())
        } else {
            None
        };
        let trailing: AnyElement = match (update_button, regular) {
            (Some(update), Some(regular)) => div().flex_none().flex().items_center().gap(space::S2).child(update).child(regular).into_any_element(),
            (Some(update), None) => update,
            (None, Some(regular)) => regular,
            (None, None) => div().into_any_element(),
        };
        // A local integration says its computer, in place of the words it hasn't.
        let address = item.address.clone().filter(|address| !address.is_empty());
        let (summary, detail) = row_lines(item);
        let pressable = !(section == Section::Skills && item.origin.as_deref() == Some("found") && item.actions.is_empty());
        let clicked = item.clone();
        let summary_line = (!summary.is_empty()).then(|| {
            let line = div().truncate().text_role(TextRole::RowDetail).text_color(c.text_muted);
            match &address {
                Some(_) => {
                    let id = item.id.clone();
                    line.debug_selector(move || format!("market-address-{id}"))
                }
                None => line,
            }
            .child(summary)
        });
        let row = ListRow::new(SharedString::from(format!("market-item-{id}")), item.title.clone())
            .inset()
            .spacing(RowSpacing::Dense)
            .start_slot(tile)
            .when_some(summary_line, |row, line| row.description_element(line))
            .when_some(detail, |row, detail| row.below(div().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(detail)))
            .end_slot(trailing)
            .when(pressable, |row| row.on_click(cx.listener(move |this, _, window, cx| this.open_item(section, &clicked, window, cx))));
        // (A hairline under each, in either column: at the foot of the taller of the two.)
        div().h_full().flex().flex_col().child(row).child(div().flex_1()).child(Divider::horizontal()).into_any_element()
    }

    /// Rows two to a line, each half the width (one to a line in a narrow window).
    fn rows(&mut self, section: Section, items: &[MarketItem], switch_title: &str, cx: &mut Context<Self>) -> AnyElement {
        let two = self.width.get() >= TWO_COLUMNS;
        let rows: Vec<AnyElement> = items.iter().map(|item| self.row(section, item, switch_title, cx)).collect();
        if !two {
            return div().flex().flex_col().children(rows).into_any_element();
        }
        let mut lines = Vec::new();
        let mut rows = rows.into_iter();
        while let Some(left) = rows.next() {
            let right = rows.next();
            lines.push(div().flex().items_stretch().gap(space::S6).child(div().flex_1().min_w_0().child(left)).child(div().flex_1().min_w_0().children(right)).into_any_element());
        }
        div().flex().flex_col().children(lines).into_any_element()
    }

    fn group(&self, title: String, note: String, body: AnyElement) -> AnyElement {
        let key = slug(&title);
        let header = ListHeader::new(SharedString::from(format!("market-group-header-{key}")), title)
            .meta(note);
        div().debug_selector(move || format!("market-group-{key}")).flex().flex_col().child(header).child(body).into_any_element()
    }

    fn catalog(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(area) = self.area().cloned() else { return Vec::new() };
        let section = self.section;
        let switch_title = area.here.as_ref().map(|here| here.switch_title.clone()).unwrap_or_default();
        let mut out = Vec::new();
        if section == Section::Agents && area.count == 0 {
            return out;
        }
        // One list, narrowed by the chips over it: what's shown, and the way back to all.
        let line = (self.category.is_some() || self.added || self.missing).then(|| self.filtered_line(&area, cx));
        let list = if area.items.is_empty() {
            kuvo_ui::Empty::new("market-empty", area.empty.clone()).into_any_element()
        } else {
            self.rows(section, &area.items, &switch_title, cx)
        };
        out.push(div().pt(space::S6).flex().flex_col().gap(space::S2).children(line).child(list).into_any_element());
        // This computer's own skills: Recently Deleted. (Other Places is gone: #5474.)
        let yours = self.category.as_deref().is_none_or(|category| category == "Your skills");
        if section == Section::Skills && yours && self.words.trim().is_empty() && let Some(here) = &area.here {
            if let Some(problem) = &here.problem {
                out.push(div().pt(space::S6).child(Notice::said("market-here-problem", Tone::Warning, problem.clone())).into_any_element());
            }
            if let Some(deleted) = here.deleted.clone().filter(|deleted| !deleted.items.is_empty()) {
                let rows: Vec<AnyElement> = deleted
                    .items
                    .iter()
                    .map(|item| {
                        let id = item.id.clone();
                        self.plain_row(
                            format!("market-deleted-{}", slug(&item.id)),
                            item.title.clone(),
                            Some(item.summary.clone()),
                            Button::new(SharedString::from(format!("market-restore-{}", slug(&item.id))), deleted.action.title.clone())
                                .size(ButtonSize::Small)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let id = id.clone();
                                    this.page_action(move |client| client.restore_skill(&id), window, cx);
                                }))
                                .into_any_element(),
                            cx,
                        )
                    })
                    .collect();
                let body = div().flex().flex_col().children(rows).into_any_element();
                out.push(self.group(deleted.title.clone(), deleted.note.clone(), body));
            }
        }
        out
    }

    /// What the filtered line says now, where a filter is on.
    pub fn filtered_line_words(&self) -> Option<String> {
        let area = self.area().filter(|_| self.category.is_some() || self.added || self.missing)?;
        area.filtered_line.clone()
    }

    fn filtered_line(&self, area: &MarketArea, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let words = area.filtered_line.clone();
        div()
            .debug_selector(|| "market-filtered".into())
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).children(words))
            .child(
                div()
                    .id("market-clear-filter")
                    .debug_selector(|| "market-clear-filter".into())
                    .cursor_pointer()
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_muted)
                    .hover(|s| s.text_color(c.text))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx)))
                    .child("Clear Filter"),
            )
            .into_any_element()
    }

    fn plain_row(&self, key: String, title: String, line: Option<String>, trailing: AnyElement, _cx: &mut Context<Self>) -> AnyElement {
        let row = ListRow::new(SharedString::from(key.clone()), title).selector(key).inset().spacing(RowSpacing::Dense).description(line.unwrap_or_default()).end_slot(trailing);
        div().flex().flex_col().child(row).child(Divider::horizontal()).into_any_element()
    }

    // ---- Sheets ----

    /// A sheet's card: its title and close, what's in it, and its foot (what went wrong, on the
    /// left; its buttons on the right).
    fn frame(&self, key: &'static str, width: f32, title: SheetHead, body: Vec<AnyElement>, buttons: Vec<AnyElement>, note: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        self.frame_parts(key, width, title, body, Vec::new(), buttons, note, cx)
    }

    /// The same, with buttons on the left of its foot too (what undoes: Disconnect, Remove). A
    /// sheet about one thing has its head for a title: the thing's tile, its name and what it is,
    /// once, in place of a title over a repeat of it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn frame_parts(&self, key: &'static str, width: f32, title: SheetHead, body: Vec<AnyElement>, left: Vec<AnyElement>, buttons: Vec<AnyElement>, note: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let problem = self.sheet_problem.clone();
        let words = match &title {
            SheetHead::Title(title) if !title.is_empty() => title.clone(),
            SheetHead::Subject { name: SubjectName::Words(name), .. } => name.clone(),
            // (Still read, or couldn't be: what kind of thing it's about.)
            _ if matches!(self.sheet, Some(Sheet::App(_))) => "Integration".to_owned(),
            _ => "Skill".to_owned(),
        };
        let sheet = kuvo_ui::Modal::new(key, words)
            .bars()
            .track_focus(&self.sheet_focus)
            .when(matches!(self.sheet, Some(Sheet::Add(_))), |sheet| sheet.capture_action(cx.listener(|this, _: &kuvo_ui::text_field::Cancel, _, cx| {
                this.close_sheet(cx);
                cx.stop_propagation();
            })))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_sheet(cx);
                }
            }))
            .w(px(width))
            .max_h(px(680.));
        let sheet = match title {
            SheetHead::Title(_) => sheet,
            SheetHead::Subject { tile, name, words, detail } => {
                let sheet = sheet.head(tile).description(words).title_detail(detail.unwrap_or_default());
                match name {
                    SubjectName::Words(_) => sheet,
                    SubjectName::Drawn(name) => sheet.title_element(name),
                }
            }
        };
        let mut sheet = sheet
            .close_beside_buttons()
            .close("market-sheet-close", cx.listener(|this, _, _, cx| this.close_sheet(cx)))
            .when(matches!(self.sheet, Some(Sheet::App(_))), |d| d.track_body_scroll(&self.sheet_scroll))
            .children(body)
            .footer_start(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(space::S3)
                    .children((!left.is_empty()).then(|| div().flex_none().flex().items_center().gap(space::S2).children(left)))
                    .child(
                        div()
                            .debug_selector(|| "market-sheet-note".into())
                            .flex_1()
                            .min_w_0()
                            .text_ui(TypeSize::Caption)
                            .text_color(if problem.is_some() { c.danger } else { c.text_muted })
                            .children(problem.or(note)),
                    ),
            );
        for button in buttons {
            sheet = sheet.button(button);
        }
        sheet.into_any_element()
    }

    fn cancel(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("market-sheet-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx))).into_any_element()
    }

    fn label(&self, words: String, cx: &mut Context<Self>) -> AnyElement {
        div().text_ui(TypeSize::Caption).medium().text_color(cx.theme().colors.text_muted).child(words).into_any_element()
    }

    fn input(&self, key: String, field: &Entity<TextField>, mono: bool, _cx: &mut Context<Self>) -> AnyElement {
        let input = kuvo_ui::TextInput::new(field).selector(key);
        if mono { input.mono() } else { input }.into_any_element()
    }

    fn form_field(&self, field: &FormField, text: &Entity<TextField>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(self.label(field.title.clone(), cx))
            .child(self.input(format!("market-field-{}", field.id), text, field.mono, cx))
            .children(field.line.clone().map(|line| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(line)))
            .into_any_element()
    }

    /// A sheet's head: the thing's tile, its name, what it is, and where it's from.
    fn subject(&self, tile: AnyElement, title: String, summary: String, extra: Option<String>) -> SheetHead {
        SheetHead::Subject { tile, name: SubjectName::Words(title), words: summary, detail: extra }
    }

    fn waiting(&self, words: &str, cx: &mut Context<Self>) -> AnyElement {
        let _ = cx;
        div().py(space::S4).flex().justify_center().child(kuvo_ui::small::LoadingLabel::new("market-sheet-loading", words.to_owned())).into_any_element()
    }

    fn form_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Form(sheet)) = &self.sheet else { return None };
        let mut body = Vec::new();
        for field in &sheet.form.fields {
            if field.choices.is_empty() {
                if let Some((_, text)) = sheet.fields.iter().find(|(each, _)| each.id == field.id) {
                    body.push(self.form_field(field, text, cx));
                }
                continue;
            }
            let picked = sheet.picked.get(&field.id).cloned();
            let choices: Vec<kuvo_ui::Segment> = field
                .choices
                .iter()
                .map(|choice| {
                    let on = picked.as_deref() == Some(choice.id.as_str());
                    let (field_id, choice_id) = (field.id.clone(), choice.id.clone());
                    kuvo_ui::Segment::new(choice.title.clone())
                        .id(format!("market-choice-{}", choice.id))
                        .selected(on)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(Sheet::Form(sheet)) = &mut this.sheet {
                                sheet.picked.insert(field_id.clone(), choice_id.clone());
                                cx.notify();
                            }
                        }))
                })
                .collect();
            body.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(self.label(field.title.clone(), cx))
                    .child(kuvo_ui::Segmented::new(format!("market-choices-{}", field.id)).wraps().segments(choices))
                    .into_any_element(),
            );
        }
        let (title, submit) = (sheet.form.title.clone(), sheet.form.submit.clone());
        let width = if sheet.fields.iter().any(|(field, _)| field.mono) { 640. } else { 520. };
        let buttons = vec![
            self.cancel(cx),
            Button::new("market-sheet-submit", submit).primary().loading(self.working).disabled(self.working).on_click(cx.listener(|this, _, window, cx| this.submit_form(window, cx))).into_any_element(),
        ];
        Some(self.frame("market-form-sheet", width, SheetHead::Title(title), body, buttons, None, cx))
    }

    fn pair_rows(&self, pairs: &[(Entity<TextField>, Entity<TextField>)], cx: &mut Context<Self>) -> Vec<AnyElement> {
        pairs
            .iter()
            .enumerate()
            .map(|(ix, (key, value))| {
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().w(px(180.)).flex_none().child(self.input(format!("market-add-pair-key-{ix}"), key, true, cx)))
                    .child(div().flex_1().min_w_0().child(self.input(format!("market-add-pair-value-{ix}"), value, true, cx)))
                    .child(Button::icon_only(SharedString::from(format!("market-add-pair-remove-{ix}")), IconName::Close, "Remove").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Sheet::Add(sheet)) = &mut this.sheet
                            && ix < sheet.pairs.len()
                        {
                            sheet.pairs.remove(ix);
                            cx.notify();
                        }
                    })))
                    .into_any_element()
            })
            .collect()
    }

    /// Add Integration: the link or command, where it goes (a link: every computer; a command: the
    /// computer picked), its name, and Advanced folded.
    fn add_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return None };
        let c = cx.theme().colors.clone();
        let (input, name, header, header_problem, kind, problem, advanced, pairs, codemode) = (
            sheet.input.clone(), sheet.name.clone(), sheet.header.clone(), sheet.header_problem.clone(),
            sheet.kind().map(str::to_owned), sheet.check_problem.clone(), sheet.advanced, sheet.pairs.clone(), sheet.codemode,
        );
        let (words, name_taken) = (sheet.words.clone(), sheet.name_taken);
        let picked = sheet.computer.clone().or_else(|| self.computers().into_iter().find(|each| each.here).map(|each| each.key));
        let typed = !input.read(cx).text().trim().is_empty();
        let small_icon = |icon: IconName| Icon::new(icon).size(IconSize::XSmall).color(c.text_faint);
        let note = |words: String| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(words);
        // Where it goes, as the box read it.
        let mut on_computer: Option<String> = None;
        let detected: Option<AnyElement> = match kind.as_deref() {
            Some("local") => {
                let computers = self.computers();
                let shown = computers.iter().find(|each| Some(&each.key) == picked.as_ref()).map(|each| each.name.clone()).unwrap_or_default();
                on_computer = Some(shown.clone());
                let trigger = kuvo_ui::Dropdown::new("market-add-computer", shown).chip().into_any_element();
                let view = cx.entity().downgrade();
                let menu = PopoverMenu::new("market-add-computer-menu", trigger, move |_, cx| {
                    let (view, computers) = (view.clone(), computers.clone());
                    cx.new(|cx| {
                        let mut menu = Menu::new(cx).width(px(240.));
                        for each in computers {
                            let (view, key) = (view.clone(), each.key.clone());
                            let can = each.available && (each.here || each.integrations);
                            menu = menu.entry(MenuEntry::new(each.name.clone()).icon(IconName::Computer).disabled(!can).on_select(move |_, cx| {
                                view.update(cx, |this, cx| this.pick_computer(key.clone(), cx)).ok();
                            }));
                        }
                        menu
                    })
                });
                Some(
                    div()
                        .debug_selector(|| "market-add-local".into())
                        .pt(px(2.))
                        .flex()
                        .items_center()
                        .gap(space::S1_5)
                        .child(small_icon(IconName::Terminal))
                        .child(note("Runs on".into()))
                        .child(menu)
                        .into_any_element(),
                )
            }
            _ => None,
        };
        let problem = problem.filter(|_| typed).map(|why| div().debug_selector(|| "market-add-check-problem".into()).pt(px(2.)).text_ui(TypeSize::Caption).text_color(c.text_faint).child(why).into_any_element());
        // The name's taken there already: said quietly under it, to be changed (or, for a command,
        // put on another computer).
        let taken = (name_taken && typed).then(|| {
            let why = match on_computer.filter(|name| !name.is_empty()) {
                Some(computer) => format!("{computer} already has an integration with this name."),
                None => "An integration already has this name.".to_owned(),
            };
            div().debug_selector(|| "market-add-name-taken".into()).pt(px(2.)).text_ui(TypeSize::Caption).text_color(c.text_muted).child(why).into_any_element()
        });
        let mut body = vec![
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(self.label(words.label.clone(), cx))
                .child(self.input("market-add-input".into(), &input, true, cx))
                .children(detected)
                .children(problem)
                .into_any_element(),
            div().flex().flex_col().gap(space::S1)
                .when(kind.as_deref() == Some("web"), |field| field.debug_selector(|| "market-add-web".into()))
                .child(self.label("Name".into(), cx))
                .child(self.input("market-add-name".into(), &name, false, cx)).children(taken).into_any_element(),
        ];
        let pasted = !sheet.key.read(cx).text().is_empty();
        if sheet.host.is_some() {
            let mut field = div().flex().flex_col().gap(space::S1)
                .child(self.label(if sheet.needs_key || pasted || sheet.chosen.is_some() { "API key" } else { "API key (optional)" }.into(), cx));
            if let Some(item) = &sheet.chosen {
                field = field.child(Button::new("market-key-clear",format!("{} ×", item.name)).ghost().on_click(cx.listener(|this,_,window,cx| {
                    if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                        sheet.saving = None;
                        this.working = false;
                        this.sheet_problem = None;
                        sheet.clear_key(cx);
                        window.focus(&sheet.key.read(cx).focus_handle(cx),cx);
                        cx.notify();
                    }
                })));
                if item.shared {
                    field = field.child(note("Bots can read this key in commands.".into()))
                        .child(Button::new("market-key-fresh","Paste a fresh key").ghost().on_click(cx.listener(|this,_,window,cx| {
                            if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                                sheet.saving = None;
                                this.working = false;
                                this.sheet_problem = None;
                                sheet.clear_key(cx);
                                window.focus(&sheet.key.read(cx).focus_handle(cx),cx);
                                cx.notify();
                            }
                        })));
                }
            } else {
                field = field.child(self.input("market-api-key".into(), &sheet.key, false, cx));
                if !pasted {
                    if sheet.needs_key { field = field.child(note("This service needs a key.".into()).debug_selector(|| "market-key-needed".into())); }
                    if let Some(item) = &sheet.suggestion {
                        field = field.child(Button::new("market-key-use",format!("Use “{}” from the Vault",item.name)).ghost().icon(IconName::Key).size(ButtonSize::Small)
                            .on_click(cx.listener(|this,_,_,cx| {
                                if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                                    sheet.saving = None;
                                    this.working = false;
                                    this.sheet_problem = None;
                                    sheet.chosen = sheet.suggestion.clone();
                                    cx.notify();
                                }
                            })));
                    }
                }
            }
            body.push(field.into_any_element());
            if pasted {
                body.push(div().flex().flex_col().gap(space::S1)
                    .child(self.label("Key name in the Vault".into(),cx))
                    .child(self.input("market-key-name".into(),&sheet.key_name,false,cx)).into_any_element());
            }
        }
        if sheet.custom_header {
            let rows = self.pair_rows(&pairs, cx);
            body.push(
                div()
                    .debug_selector(|| "market-key-header-needed".into())
                    .flex()
                    .flex_col()
                    .gap(space::S3)
                    .children(header_problem.map(|why| div().debug_selector(|| "market-key-refused".into()).text_ui(TypeSize::Caption).text_color(c.danger).child(why)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(self.label("Header name".into(), cx))
                            .child(self.input("market-key-header".into(), &header, true, cx)),
                    )
                    .child(
                        Button::new("market-key-add-header", "Add another header")
                            .ghost()
                            .size(ButtonSize::Small)
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _, window, cx| this.add_pair(window, cx))),
                    )
                    .children(rows)
                    .into_any_element(),
            );
        }
        // Advanced: headers for a link, variables for a command, and Code Mode.
        let toggle = div()
            .id("market-add-advanced")
            .debug_selector(|| "market-add-advanced".into())
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(space::S1)
            .text_ui(TypeSize::Caption)
            .medium()
            .text_color(c.text_muted)
            .hover(|s| s.text_color(c.text))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                    sheet.advanced = !sheet.advanced;
                    cx.notify();
                }
            }))
            .child("Advanced")
            .child(kuvo_ui::Disclosure::new(advanced).vertical());
        let mut folded = div().flex().flex_col().gap(space::S3).child(toggle);
        let keyed = sheet.custom_header || (sheet.host.is_some() && (pasted || sheet.chosen.is_some()) && pairs.is_empty());
        if advanced {
            let mut inner = div().flex().flex_col().gap(space::S4).pl(space::S4);
            if !keyed && let Some(kind) = kind.as_deref() {
                let (label, add) = if kind == "local" { ("Environment Variables", "Add Variable") } else { ("Headers", "Add Header") };
                let rows = self.pair_rows(&pairs, cx);
                inner = inner.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::S1_5)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(self.label(label.into(), cx))
                                .child(Button::new("market-add-pair-add", add).ghost().size(ButtonSize::Small).icon(IconName::Plus).on_click(cx.listener(|this, _, window, cx| this.add_pair(window, cx)))),
                        )
                        .children(rows),
                );
            }
            inner = inner.child(
                ListRow::new("market-add-codemode-row", "Code Mode")
                    .spacing(RowSpacing::Dense)
                    .description("Best for integrations with many tools.")
                    .end_slot(Switch::new("market-add-codemode", codemode).on_change({
                        let view = cx.entity().downgrade();
                        move |on, _, cx| {
                            view.update(cx, |this, cx| {
                                if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                                    sheet.codemode = on;
                                    cx.notify();
                                }
                            })
                            .ok();
                        }
                    })),
            );
            folded = folded.child(inner);
        }
        body.push(folded.into_any_element());
        let buttons = vec![
            self.cancel(cx),
            Button::new("market-add-submit", if pasted { "Save key and add".to_owned() } else { words.submit.clone() })
                .primary()
                .loading(self.working)
                .disabled(!typed || name_taken || self.working || sheet.missing_key(cx))
                .on_click(cx.listener(|this, _, window, cx| this.add_integration(window, cx)))
                .into_any_element(),
        ];
        Some(self.frame("market-add-sheet", 560., SheetHead::Title(words.title.into()), body, buttons, None, cx))
    }

    fn app_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        // (An integration the box keeps per computer: its computers are the sheet.)
        if matches!(&sheet.details, Reading::Ready(details) if !details.item.sign_ins.is_empty()) {
            return self.checklist_sheet(cx);
        }
        let id = sheet.id.clone();
        let details = match &sheet.details {
            Reading::Ready(details) => Some(details.clone()),
            _ => None,
        };
        let failed = match &sheet.details {
            Reading::Failed(why) => Some(why.clone()),
            _ => None,
        };
        let fields = sheet.fields.clone();
        let sign_in = sheet.sign_in.clone();
        let callback = sheet.callback.clone();
        let c = cx.theme().colors.clone();
        let listed = self.app_item(&id).cloned().or_else(|| details.as_ref().map(|details| details.item.clone()));
        let mut body = Vec::new();
        let head = listed.as_ref().map(|item| {
            let tile = self.tile(Section::Apps, item, 44., cx);
            let place = item.is_local().then(|| item.computer_name.clone().map(|name| format!("On {name}"))).flatten();
            self.subject(tile, item.title.clone(), item.summary.clone(), details.as_ref().and_then(|details| details.url.clone()).or(place))
        });
        let mut buttons = vec![self.cancel(cx)];
        let mut left = Vec::new();
        match (&details, &failed) {
            (_, Some(why)) => body.push(self.sheet_failure("market-sheet-failed", why.clone(), cx)),
            (None, _) => body.push(self.waiting("Loading…", cx)),
            (Some(details), _) => {
                if let Some(status) = &details.item.status {
                    body.push(self.status(status, cx));
                }
                if let Some(sign_in) = &sign_in {
                    body.push(
                        div()
                            .debug_selector(|| "market-signing-in".into())
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(kuvo_ui::small::spinner("market-sign-in-spinner", IconSize::XSmall, c.text_muted))
                            .child(div().text_ui(TypeSize::Small).text_color(c.text).child(sign_in.title.clone()))
                            .into_any_element(),
                    );
                    // (A sign-in for another computer finishes with the address the browser here ends on.)
                    if !self.client.here() {
                        body.push(
                            div()
                                .flex()
                                .flex_col()
                                .gap(space::S1)
                                .child(self.label(sign_in.callback_label.clone(), cx))
                                .child(self.input("market-field-callback".into(), &callback, true, cx))
                                .into_any_element(),
                        );
                        buttons.push(Button::new("market-finish-sign-in", sign_in.submit.clone()).primary().loading(self.working).on_click(cx.listener(|this, _, window, cx| this.finish_sign_in(window, cx))).into_any_element());
                    }
                } else {
                    let ready = details.item.connection.as_deref() == Some("ready");
                    if !ready {
                        for (field, text) in &fields {
                            body.push(self.form_field(field, text, cx));
                        }
                        if let Some(help) = details.form.as_ref().and_then(|form| form.help.clone()) {
                            let host = help.split('/').nth(2).unwrap_or(&help).to_owned();
                            body.push(
                                div()
                                    .id("market-token-help")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(space::S1)
                                    .text_ui(TypeSize::Caption)
                                    .text_color(c.text_muted)
                                    .hover(|s| s.text_color(c.text))
                                    .on_click(move |_, _, cx| kuvo_ui::links::open(&help, kuvo_ui::links::Place::Marketplace, cx))
                                    .child(Icon::new(IconName::External).size(IconSize::XSmall).color(c.text_faint))
                                    .child(host)
                                    .into_any_element(),
                            );
                        }
                    }
                    let actions = details.item.actions.clone();
                    let primary = actions.iter().position(|action| action.id == "add" || action.id == "connect");
                    for (ix, action) in actions.into_iter().enumerate() {
                        let id = action.id.clone();
                        let mut button = Button::new(SharedString::from(format!("market-app-{id}")), action.title.clone()).disabled(!action.enabled || self.working);
                        let primary = Some(ix) == primary;
                        if primary {
                            button = button.primary().loading(self.working);
                        } else if action.destructive() {
                            button = button.destructive();
                        }
                        let button = button.on_click(cx.listener(move |this, _, window, cx| {
                            if action.confirm.is_some() {
                                this.ask_first(action.clone(), window, cx);
                            } else {
                                this.app_action(&id, window, cx);
                            }
                        })).into_any_element();
                        if primary { buttons.push(button) } else { left.push(button) }
                    }
                }
            }
        }
        let width = if left.is_empty() { 520. } else { 640. };
        Some(self.frame_parts("market-app-sheet", width, head.unwrap_or(SheetHead::Title(String::new())), body, left, buttons, None, cx))
    }

    fn agent_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Agent(sheet)) = &self.sheet else { return None };
        let c = cx.theme().colors.clone();
        let (details, options) = (match &sheet.details {
            Reading::Ready(details) => Ok(details.clone()),
            Reading::Failed(why) => Err(Some(why.clone())),
            Reading::NotYet => Err(None),
        }, match &sheet.options {
            Reading::Ready(options) => Ok(options.clone()),
            Reading::Failed(why) => Err(Some(why.clone())),
            Reading::NotYet => Err(None),
        });
        let (computer, model, on, name) = (sheet.computer.clone(), sheet.model.clone(), sheet.on.clone(), sheet.name.clone());
        let mut body = Vec::new();
        let mut buttons = vec![self.cancel(cx)];
        let details = match details {
            Ok(details) => details,
            Err(why) => {
                body.push(match why {
                    Some(why) => self.sheet_failure("market-sheet-failed", why, cx),
                    None => self.waiting("Loading…", cx),
                });
                return Some(self.frame("market-agent-sheet", 600., SheetHead::Title("Add Bot".into()), body, buttons, None, cx));
            }
        };
        let labels = details.labels.clone();
        let face = crate::bot_face::still_bot_face(&details.item.id, &item_look(&details.item), px(44.));
        let head = self.subject(face.into_any_element(), details.item.title.clone(), details.item.summary.clone(), None);
        body.push(div().flex().flex_col().gap(space::S1).child(self.label(labels.name.clone().unwrap_or_default(), cx)).child(self.input("market-field-name".into(), &name, false, cx)).into_any_element());
        // Runs on: the setup's computers, those away shown but not picked.
        let computers = details.computers.clone();
        let shown = computers.iter().find(|each| Some(&each.key) == computer.as_ref()).map(|each| each.name.clone()).unwrap_or_default();
        let view = cx.entity().downgrade();
        let computer_menu = PopoverMenu::new(
            "market-computer-menu",
            picker("market-computer", Some(Icon::new(IconName::Computer).size(IconSize::Nav).color(c.icon).into_any_element()), shown, (computers.len() > 1).then(|| format!("{} computers", computers.len()))),
            move |_, cx| {
                let (view, computers) = (view.clone(), computers.clone());
                cx.new(|cx| {
                    let mut menu = Menu::new(cx).width(px(280.));
                    for each in computers {
                        let (view, key) = (view.clone(), each.key.clone());
                        menu = menu.entry(MenuEntry::new(each.name.clone()).icon(IconName::Computer).disabled(!each.available).on_select(move |window, cx| {
                            view.update(cx, |this, cx| this.read_options(key.clone(), window, cx)).ok();
                        }));
                    }
                    menu
                })
            },
        )
        .fill();
        body.push(div().flex().flex_col().gap(space::S1).child(self.label(labels.computer.clone().unwrap_or_default(), cx)).child(computer_menu).into_any_element());
        match &options {
            Err(Some(why)) => body.push(self.sheet_failure("market-options-failed", why.clone(), cx)),
            Err(None) => body.push(self.waiting("Loading…", cx)),
            Ok(options) => {
                let offered = options.offered.clone();
                // The one model picker (#975): the agent's model, as anywhere a model's picked.
                let shown = model.as_ref().and_then(|model| offered.models.iter().find(|each| each.is(model)));
                let picked = shown.map(|each| each.name.clone()).unwrap_or_default();
                let mark = shown.and_then(|each| {
                    let (_, path) = kuvo_ui::icon::provider_mark(&each.provider_id)?;
                    Some(kuvo_ui::icon::Mark::new(path).icon_size(IconSize::Nav).color(kuvo_ui::icon::provider_mark_color(&each.provider_id).unwrap_or(c.icon)).into_any_element())
                });
                let leading = mark.unwrap_or_else(|| Icon::new(IconName::Sparkle).size(IconSize::Nav).color(c.icon).into_any_element());
                let view = cx.entity().downgrade();
                let model_menu = PopoverMenu::view("market-model-menu", picker("market-model", Some(leading), picked, None), move |window, cx| {
                    view.update(cx, |this, cx| this.agent_model_picker(window, cx)).ok().flatten().expect("an agent's sheet with its models opens its picker")
                })
                .with_handle(self.model_menu.clone())
                .fill();
                body.push(div().flex().flex_col().gap(space::S1).child(self.label(labels.model.clone().unwrap_or_default(), cx)).child(model_menu).into_any_element());
                // Needed apps: connected, or what's still to do.
                if !details.item.apps.is_empty() {
                    let mut rows = Vec::new();
                    for app in &details.item.apps {
                        let item = self.app_item(app).cloned().unwrap_or_else(|| MarketItem { id: app.clone(), title: app.clone(), ..MarketItem::default() });
                        let tile = self.tile(Section::Apps, &item, 28., cx);
                        let missing = options.missing.iter().find(|each| &each.id == app).cloned();
                        let trailing: AnyElement = match missing {
                            Some(missing) => {
                                let app = app.clone();
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::S2)
                                    .child(self.status(&kuvo_box::marketplace::Status { words: missing.words.clone(), tone: "warning".into() }, cx))
                                    .when(missing.connect, |d| {
                                        d.child(Button::new(SharedString::from(format!("market-connect-{app}")), "Connect").size(ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| {
                                            let back = this.sheet.take().map(Box::new);
                                            this.open_app(&app, back, window, cx);
                                        })))
                                    })
                                    .into_any_element()
                            }
                            None => match &item.status {
                                Some(status) => self.status(status, cx),
                                None => div().into_any_element(),
                            },
                        };
                        rows.push(ListRow::new(SharedString::from(format!("market-needs-{app}")), item.title.clone()).spacing(RowSpacing::Dense).start_slot(tile).end_slot(trailing).into_any_element());
                    }
                    body.push(div().flex().flex_col().gap(space::S1).child(self.label(labels.apps.clone().unwrap_or_default(), cx)).children(rows).into_any_element());
                }
                // Routines: each off until turned on.
                if !options.routines.is_empty() {
                    let mut rows = Vec::new();
                    for routine in &options.routines {
                        let id = routine.id.clone();
                        let view = cx.entity().downgrade();
                        rows.push(
                            ListRow::new(SharedString::from(format!("market-routine-{id}")), routine.title.clone())
                                .spacing(RowSpacing::Dense)
                                .description(routine.note.clone())
                                .end_slot(Switch::new(SharedString::from(format!("market-routine-switch-{id}")), on.contains(&id)).on_change(move |turned, _, cx| {
                                    view.update(cx, |this, cx| {
                                        if let Some(Sheet::Agent(sheet)) = &mut this.sheet {
                                            if turned {
                                                sheet.on.insert(id.clone());
                                            } else {
                                                sheet.on.remove(&id);
                                            }
                                            cx.notify();
                                        }
                                    })
                                    .ok();
                                }))
                                .into_any_element(),
                        );
                    }
                    body.push(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(self.label(labels.routines.clone().unwrap_or_default(), cx))
                            .children(rows)
                            .when(on.is_empty(), |d| d.children(labels.off.clone().map(|off| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(off))))
                            .into_any_element(),
                    );
                }
            }
        }
        if let Some(skills) = labels.skills.clone() {
            body.push(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(skills).into_any_element());
        }
        let blocked = options.as_ref().ok().and_then(|options| options.blocked.clone());
        let ready = options.is_ok() && blocked.is_none() && self.sheet_model_set();
        let add = details.item.actions.first().map(|action| action.title.clone()).unwrap_or_default();
        buttons.push(Button::new("market-add-agent", add).primary().loading(self.working).disabled(!ready || self.working).on_click(cx.listener(|this, _, window, cx| this.add_agent(window, cx))).into_any_element());
        Some(self.frame("market-agent-sheet", 600., head, body, buttons, blocked, cx))
    }

    fn sheet_model_set(&self) -> bool {
        matches!(&self.sheet, Some(Sheet::Agent(sheet)) if sheet.model.is_some())
    }

    /// A skill's files, one picked, its text shown as it will be installed.
    fn files(&self, files: &[SkillFile], picked: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let names: Vec<AnyElement> = files
            .iter()
            .enumerate()
            .map(|(ix, file)| {
                let on = ix == picked;
                let row_bg = on.then(|| c.surface.blend(c.selected));
                let icon_color = row_bg.map_or(c.text_faint, |bg| kuvo_ui::theme::ensure_minimum_contrast(c.text_faint, bg, kuvo_ui::theme::APCA_FAINT));
                let text_color = if on {
                    row_bg.map_or(c.text, |bg| kuvo_ui::theme::ensure_minimum_contrast(c.text, bg, kuvo_ui::theme::APCA_BODY))
                } else {
                    c.text_muted
                };
                div()
                    .id(("market-file", ix))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .px(space::S1_5)
                    .h(px(24.))
                    .rounded(radius::SMALL)
                    .when(on, |d| d.bg(c.selected))
                    .hover(|s| s.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match &mut this.sheet {
                            Some(Sheet::Preview(sheet)) => sheet.file = ix,
                            Some(Sheet::Skill(sheet)) => sheet.file = ix,
                            _ => {}
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::File).size(IconSize::XSmall).color(icon_color))
                    .child(kuvo_ui::PathLine::new(file.path.clone()).color(text_color))
                    .into_any_element()
            })
            .collect();
        let text = files.get(picked).and_then(SkillFile::text).unwrap_or_default();
        div()
            .debug_selector(|| "market-skill-files".into())
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(div().flex().flex_wrap().gap(space::S1).children(names))
            .child(
                div()
                    .id("market-file-text")
                    .debug_selector(|| "market-file-text".into())
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .p(space::S3)
                    .rounded(radius::NAV)
                    .bg(c.sunken)
                    .border_1()
                    .border_color(c.border)
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(c.text)
                    .whitespace_normal()
                    .children(text.lines().map(|line| div().min_h(px(16.)).child(line.to_owned())).collect::<Vec<_>>()),
            )
            .into_any_element()
    }

    fn preview_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Preview(sheet)) = &self.sheet else { return None };
        let (preview, file) = (match &sheet.preview {
            Reading::Ready(preview) => Ok(preview.clone()),
            Reading::Failed(why) => Err(Some(why.clone())),
            Reading::NotYet => Err(None),
        }, sheet.file);
        let mut body = Vec::new();
        let mut buttons = vec![self.cancel(cx)];
        let head = match preview {
            Ok(preview) => {
                let name = preview.skill.name.clone().unwrap_or_else(|| preview.skill.id.clone());
                let source = preview.skill.source.as_ref().map(|source| format!("{} · {}", source.repository, source.commit.chars().take(7).collect::<String>()));
                let item = MarketItem { id: preview.skill.id.clone(), origin: Some(if source.is_some() { "github".into() } else { "folder".into() }), ..MarketItem::default() };
                let tile = self.tile(Section::Skills, &item, 44., cx);
                let head = self.subject(tile, name.clone(), preview.skill.description.clone().unwrap_or_default(), source);
                body.push(self.files(&preview.files, file, cx));
                buttons.push(Button::new("market-install-skill", preview.action.title.clone()).primary().loading(self.working).disabled(self.working).on_click(cx.listener(|this, _, window, cx| this.install_preview(window, cx))).into_any_element());
                head
            }
            Err(Some(why)) => {
                body.push(self.sheet_failure("market-preview-failed", why, cx));
                SheetHead::Title(String::new())
            }
            Err(None) => {
                body.push(self.waiting("Reading the skill…", cx));
                SheetHead::Title(String::new())
            }
        };
        Some(self.frame("market-preview-sheet", 600., head, body, buttons, None, cx))
    }

    fn skill_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Skill(sheet)) = &self.sheet else { return None };
        let (details, file) = (match &sheet.details {
            Reading::Ready(details) => Ok(details.clone()),
            Reading::Failed(why) => Err(Some(why.clone())),
            Reading::NotYet => Err(None),
        }, sheet.file);
        let mut body = Vec::new();
        let mut buttons = vec![self.cancel(cx)];
        let head = match details {
            Ok(details) => {
                let source = details.item.source.as_ref().and_then(|source| source.get("repository")).and_then(|repository| repository.as_str()).map(str::to_owned);
                let tile = self.tile(Section::Skills, &details.item, 44., cx);
                let head = self.subject(tile, details.item.title.clone(), details.item.summary.clone(), source);
                // (Which computer has which, where two have different skills by its name.)
                if let Some(status) = &details.item.status {
                    let key = format!("market-skill-status-{}", details.item.id);
                    body.push(div().debug_selector(move || key).child(self.status(status, cx)).into_any_element());
                }
                body.push(self.files(&details.files, file, cx));
                for action in details.item.actions.clone() {
                    let id = action.id.clone();
                    let mut button = Button::new(SharedString::from(format!("market-skill-{id}")), action.title.clone()).disabled(self.working);
                    button = match id.as_str() {
                        "add" => button.primary().loading(self.working),
                        _ if action.destructive() => button.destructive(),
                        _ => button,
                    };
                    buttons.push(button.on_click(cx.listener(move |this, _, window, cx| {
                        if action.confirm.is_some() {
                            this.ask_first(action.clone(), window, cx);
                        } else {
                            this.skill_action(&action, window, cx);
                        }
                    })).into_any_element());
                }
                head
            }
            Err(Some(why)) => {
                body.push(self.sheet_failure("market-sheet-failed", why, cx));
                SheetHead::Title(String::new())
            }
            Err(None) => {
                body.push(self.waiting("Loading…", cx));
                SheetHead::Title(String::new())
            }
        };
        Some(self.frame("market-skill-sheet", 600., head, body, buttons, None, cx))
    }

    /// A skill with a newer version: its changed files, the picked file's diff, and Update.
    fn update_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Update(sheet)) = &self.sheet else { return None };
        let (details, picked) = (match &sheet.details {
            Reading::Ready(details) => Ok(details.clone()),
            Reading::Failed(why) => Err(Some(why.clone())),
            Reading::NotYet => Err(None),
        }, sheet.picked);
        let c = cx.theme().colors.clone();
        let mut body = Vec::new();
        let mut buttons = vec![self.cancel(cx)];
        let head = match details {
            Ok(details) => {
                let source = details.item.source.as_ref().and_then(|source| source.get("repository")).and_then(|repository| repository.as_str()).map(str::to_owned);
                let tile = self.tile(Section::Skills, &details.item, 44., cx);
                let head = self.subject(tile, details.item.title.clone(), details.item.summary.clone(), source);
                match details.available.clone() {
                    Some(available) => {
                        if available.changes.is_empty() {
                            body.push(kuvo_ui::Empty::new("market-update-empty", "There’s nothing to show for this update.").into_any_element());
                        } else {
                            let rows: Vec<AnyElement> = available.changes.iter().enumerate().map(|(ix, change)| {
                                let on = ix == picked;
                                let row_bg = on.then(|| c.surface.blend(c.selected));
                                let icon_color = row_bg.map_or(c.text_faint, |bg| kuvo_ui::theme::ensure_minimum_contrast(c.text_faint, bg, kuvo_ui::theme::APCA_FAINT));
                                let text_color = if on { c.text } else { c.text_muted };
                                let mut name = div().flex().items_center().gap(space::S1).child(Icon::new(IconName::File).size(IconSize::XSmall).color(icon_color)).child(kuvo_ui::PathLine::new(change.path.clone()).color(text_color)).into_any_element();
                                let path = change.path.clone();
                                let status = match change.status.as_str() { "added" => " (new)", "deleted" => " (deleted)", _ => "" };
                                if !status.is_empty() {
                                    name = div().flex().items_center().gap(space::S1).child(name).child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(status)).into_any_element();
                                }
                                div()
                                    .id(("market-update-file", ix))
                                    .debug_selector(move || format!("market-update-file-{}", path))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(space::S1)
                                    .px(space::S1_5)
                                    .h(px(24.))
                                    .rounded(radius::SMALL)
                                    .when(on, |row| row.bg(c.selected))
                                    .hover(|style| style.bg(c.hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(Sheet::Update(sheet)) = &mut this.sheet {
                                            sheet.picked = ix;
                                            cx.notify();
                                        }
                                    }))
                                    .child(name)
                                    .into_any_element()
                            }).collect();
                            body.push(div().debug_selector(|| "market-update-files".into()).flex().flex_col().gap(space::S1).children(rows).into_any_element());
                            if let Some(change) = available.changes.get(picked) {
                                if !change.patch.is_empty() {
                                    let view = DiffView::new(SharedString::from("market-update-diff-lines"), Rc::new(parse_patch(&change.patch)))
                                        .title(change.path.clone())
                                        .counts(change.additions as usize, change.deletions as usize);
                                    body.push(div().debug_selector(|| "market-update-diff".into()).child(view).into_any_element());
                                } else {
                                    body.push(div().debug_selector(|| "market-update-binary".into()).text_ui(TypeSize::Caption).text_color(c.text_muted).child("This file isn’t text, so there’s nothing to show as a diff.").into_any_element());
                                }
                            }
                        }
                        buttons.push(Button::new("market-update-confirm", "Update").primary().loading(self.working).disabled(self.working).on_click(cx.listener(|this, _, window, cx| this.confirm_skill_update(window, cx))).into_any_element());
                    }
                    None => body.push(kuvo_ui::Empty::new("market-update-none", "This skill is up to date.").into_any_element()),
                }
                head
            }
            Err(Some(why)) => {
                body.push(self.sheet_failure("market-update-failed", why, cx));
                SheetHead::Title(String::new())
            }
            Err(None) => {
                body.push(self.waiting("Reading the skill…", cx));
                SheetHead::Title(String::new())
            }
        };
        Some(self.frame("market-update-sheet", 600., head, body, buttons, None, cx))
    }

    /// Asks first, over the sheet, in the box's words.
    fn ask_first(&mut self, action: MarketAction, window: &mut Window, cx: &mut Context<Self>) {
        self.confirming = Some(action);
        window.focus(&self.confirm_focus, cx);
        cx.notify();
    }

    /// Asked and answered: what the action does, on its sheet.
    fn confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.confirming.take() else { return };
        match &self.sheet {
            Some(Sheet::App(_)) => self.app_action(&action.id, window, cx),
            Some(Sheet::Skill(_)) => self.skill_action(&action, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn sheet_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(card) = self.remove_card(cx) {
            return Some(card);
        }
        if let Some(confirm) = self.confirming.as_ref().and_then(|action| action.confirm.clone()) {
            let card = kuvo_ui::ConfirmDialog::new("market-confirm", confirm.title, confirm.button)
                .message(confirm.body)
                .button_ids("market-confirm-cancel", "market-confirm-go")
                .track_focus(&self.confirm_focus)
                .on_cancel(crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                    this.confirming = None;
                    cx.notify();
                }))
                .on_confirm(crate::overlay::closing(cx, |this: &mut Self, window, cx| this.confirmed(window, cx)))
                .into_any_element();
            let dismiss = crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.confirming = None;
                cx.notify();
            });
            return Some(crate::settings::page::sheet(card, dismiss, cx));
        }
        let card = match &self.sheet {
            Some(Sheet::Add(_)) => self.add_sheet(cx),
            Some(Sheet::App(_)) => self.app_sheet(cx),
            Some(Sheet::Form(_)) => self.form_sheet(cx),
            Some(Sheet::Agent(_)) => self.agent_sheet(cx),
            Some(Sheet::Preview(_)) => self.preview_sheet(cx),
            Some(Sheet::Skill(_)) => self.skill_sheet(cx),
            Some(Sheet::Update(_)) => self.update_sheet(cx),
            None => None,
        }?;
        Some(crate::settings::page::sheet(card, crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_sheet(cx)), cx))
    }

    #[cfg(feature = "stand-in")]
    /// A shot's state (`market-<state>`): the area, a category, a sheet open.
    pub fn sample(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.section = match slug {
            s if s.starts_with("market-agent") || s == "market-add-agent" => Section::Agents,
            s if s.starts_with("market-skill") || s == "market-preview" || s == "market-yours" || s == "market-new-skill" => Section::Skills,
            _ => Section::Apps,
        };
        self.category = match slug {
            "market-category" => Some("Code".into()),
            "market-yours" => Some("Your skills".into()),
            _ => None,
        };
        self.added = slug == "market-added";
        self.missing = slug.starts_with("market-5571-filter");
        if slug == "market-loading" {
            self.visible = true;
            self.market = Reading::NotYet;
            cx.notify();
            return;
        }
        self.visible = true;
        self.read_now(cx);
        match slug {
            slug if slug.starts_with("market-fleet-") => self.sample_fleet(slug, window, cx),
            slug if slug.starts_with("market-5571-") => self.sample_5571(slug, window, cx),
            "market-connect" => self.open_app("github", None, window, cx),
            "market-5737-sheet-checking" => self.open_app("atlassian", None, window, cx),
            "market-connect-oauth" => self.open_app("linear", None, window, cx),
            "market-add-agent" => self.open_agent("garden-log", window, cx),
            "market-preview" => self.preview_from("https://github.com/acme/agent-skills/tree/main/pr-checklist".into(), window, cx),
            "market-skill-only-here" => self.open_skill("frontend-design", window, cx),
            "market-skill-own-version" => self.open_skill("write-changelog", window, cx),
            "market-add-link" | "market-add-command" | "market-add-taken" => {
                self.open_add(window, cx);
                let typed = match slug {
                    "market-add-link" => "https://mcp.cloudflare.com/mcp",
                    "market-add-taken" => "npx -y @modelcontextprotocol/server-filesystem ~/Projects",
                    _ => "npx -y @modelcontextprotocol/server-memory",
                };
                self.type_add(typed, cx);
            }
            "market-new-skill" => {
                // (Opened once the box has said its form.)
            }
            slug if slug.starts_with("market-skill-editor") => {
                let skill = (slug == "market-skill-editor-edit").then(|| "release".to_owned());
                self.open_skill_editor(skill, window, cx);
                if let Some(editor) = self.skill_editor().cloned() {
                    match slug {
                        "market-skill-editor-preview" => editor.update(cx, |editor, cx| editor.show("SKILL.md", true, cx)),
                        "market-skill-editor-file" => editor.update(cx, |editor, cx| editor.show("scripts/check-version.sh", false, cx)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    #[cfg(feature = "stand-in")]
    /// A shot's form, once the box has said it.
    pub fn open_sample_form(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = match slug {
            "market-new-skill" => "create",
            _ => return,
        };
        let Some(action) = self.area().and_then(|area| area.action(wanted)).cloned() else { return };
        if let Some(form) = action.form {
            self.open_form(form, FormFor::Create, window, cx);
        }
    }

    /// Typed into Add Integration's field, as typing does.
    pub fn type_add(&mut self, words: &str, cx: &mut Context<Self>) {
        if let Some(Sheet::Add(sheet)) = &self.sheet {
            let input = sheet.input.clone();
            input.update(cx, |field, cx| field.set_text(words.to_owned(), cx));
        }
    }

    #[cfg(feature = "stand-in")]
    pub fn search_placeholder<'a>(&self, cx: &'a App) -> &'a str {
        self.search.read(cx).placeholder_text()
    }

    /// Typed into the search field, as typing does.
    pub fn type_search(&mut self, words: &str, cx: &mut Context<Self>) {
        self.search.update(cx, |field, cx| field.set_text(words.to_owned(), cx));
    }
}

impl Render for MarketplaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if let Some((editor, _)) = &self.editor {
            return div().debug_selector(|| "marketplace".into()).relative().size_full().min_w_0().bg(c.surface).child(editor.clone());
        }
        let header = self.header(cx);
        let problem = self.problem.clone();
        let catalog = self.catalog(cx);
        let sheet = self.sheet_view(cx);
        let sheet = sheet.or_else(|| self.import_sheet(_window.viewport_size(), cx));
        let width = self.width.clone();
        let entity = cx.entity().downgrade();
        div()
            .debug_selector(|| "marketplace".into())
            .relative()
            .size_full()
            .min_w_0()
            .bg(c.sidebar)
            .child(
                div()
                    .id("market-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    // A short loading view would clamp the saved catalog position to zero.
                    .when(self.area().is_some(), |d| d.track_scroll(&self.page_scroll))
                    .child(
                        div().w_full().flex().justify_center().px(px(36.)).pt(space::S6).pb(px(48.)).child(
                            div()
                                .relative()
                                .w_full()
                                .max_w(px(MAX_W))
                                .flex()
                                .flex_col()
                                // (The catalog's groups bring their own room over them: their headers'.)
                                .child(div().flex().flex_col().gap(space::S6).child(header).children(problem.map(|problem| Notice::said("market-problem", Tone::Warning, problem))))
                                .child(div().flex().flex_col().children(catalog))
                                // The catalog's width: one column or two (drawn again when it changes).
                                .child(
                                    canvas(
                                        move |bounds, _, cx| {
                                            let inner = f32::from(bounds.size.width);
                                            if (width.get() - inner).abs() > 0.5 {
                                                width.set(inner);
                                                entity.update(cx, |_, cx| cx.notify()).ok();
                                            }
                                        },
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .size_full(),
                                ),
                        ),
                    ),
            )
            .children(sheet)
    }
}

/// Whether search words are a link to a skill on GitHub (previewed, not searched for).
fn is_link(words: &str) -> bool {
    let words = words.trim();
    words.starts_with("https://github.com/") || words.starts_with("github.com/")
}

fn slug(words: &str) -> String {
    words.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-")
}

/// A ready-made bot's face, in its row and its sheet: its own look as the box gives it, else one
/// steady for its id.
fn item_look(item: &MarketItem) -> Look {
    item.look.clone().unwrap_or_else(|| agent_look(&item.id))
}

/// A face for a bot the box gives no look: steady for its id, from Kuvo's own looks.
fn agent_look(id: &str) -> Look {
    const COLORS: [&str; 8] = ["indigo", "coral", "sky", "violet", "mint", "amber", "pink", "lime"];
    const SHAPES: [&str; 6] = ["squircle", "round", "pebble", "gem", "bloom", "dome"];
    let sum = id.bytes().fold(7u32, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte as u32));
    Look { color: COLORS[(sum % 8) as usize].into(), shape: SHAPES[((sum / 8) % 6) as usize].into(), face: "calm".into() }
}

fn new_request() -> String {
    let id: String = BoxClient::new_id().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).collect();
    let mut id = format!("market-{id}");
    while id.len() < 22 {
        id.push('0');
    }
    id.chars().take(43).collect()
}

/// A picker's face: what's picked, what's beside it, and the menu's chevron.
fn picker(key: &'static str, leading: Option<AnyElement>, value: String, trailing: Option<String>) -> AnyElement {
    kuvo_ui::Dropdown::new(key, value)
        .full_width()
        .when_some(leading, |d, leading| d.leading(leading))
        .when_some(trailing, |d, trailing| d.detail(trailing))
        .into_any_element()
}


/// What a Marketplace sheet has for a title: words, or (a sheet about one thing) its head.
pub(crate) enum SheetHead {
    Title(String),
    Subject { tile: AnyElement, name: SubjectName, words: String, detail: Option<String> },
}

/// A head's name: its words, or drawn by the sheet (with a field to rename it, say).
pub(crate) enum SubjectName {
    Words(String),
    Drawn(AnyElement),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_link_is_previewed_and_other_words_searched() {
        assert!(is_link("https://github.com/acme/skills/tree/main/pr"));
        assert!(is_link(" github.com/acme/skills"));
        assert!(!is_link("github"));
    }

    #[test]
    fn an_add_request_is_as_long_as_the_box_takes() {
        let id = new_request();
        assert!((22..=43).contains(&id.len()), "{id}");
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')));
    }
}
