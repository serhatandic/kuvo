//! The Marketplace (#750): integrations to connect and skills, free, for the whole setup. The box
//! serves all of it (`kuvo/marketplace`, PROTOCOL.md "Marketplace"): the page's rows and what each
//! says, what any pasted text leads to, each logo, and the words of every action and form. This
//! view draws it as one page (`home`): a field that searches and takes any link, what it led to
//! under it (`look`), or the page's two halves, Yours and Browse. An integration, a skill, an update
//! and what was deleted are pages in its place (`pages`, `integration`); only removing asks over it.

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
use kuvo_box::marketplace::{
    AddIntegration, AppDetails, Connected, FormField, Market, MarketAction, MarketArea,
    MarketComputer, MarketForm, MarketItem, MarketQuery, SignIn, SkillDetails, SkillFile, SkillPreview,
};
use kuvo_ui::output::{DiffView, parse_patch};
use kuvo_ui::menu::{Menu, MenuEntry, PopoverMenu, Tooltip};
use kuvo_ui::small::Switch;
use kuvo_ui::text_field::{PastEdge, TextField, TextFieldEvent};
use kuvo_ui::theme::{radius, space};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Divider, Icon, IconName, IconSize, ListHeader, ListRow, Notice, RowSpacing, StyledType, TextRole, Tone, TypeSize};

use crate::areas::{Reachability, Reading};

mod add_page;
mod home;
mod import_page;
mod integration;
mod look;
mod pages;
mod places;
#[cfg(feature = "stand-in")]
mod samples;
mod sign_ins;
mod skill_editor;
use home::{Home, try_words};
pub use home::{Half, MarketEvent};
pub use sign_ins::{RowWords, SheetWords};
pub use skill_editor::{EditorEvent, SkillEditorView};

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
    /// Each computer's sign-in, where the box keeps them per computer (#5457).
    checklist: sign_ins::Checklist,
    /// Opened for one computer's sign-in (its key; from its row in the Vault, #5638): read so.
    focus: Option<String>,
}

struct SkillSheet {
    id: String,
    details: Reading<SkillDetails>,
    file: usize,
    /// Added from this page.
    just_added: bool,
    /// A newer version is being looked for.
    checking: bool,
    /// What looking for a newer version, or installing one, ended in.
    checked: Option<String>,
}

/// A skill with a newer version: what changes, and Update to install it.
struct UpdateSheet {
    id: String,
    details: Reading<SkillDetails>,
    /// Changed files shown whole, by their place in the list.
    opened: HashSet<usize>,
    /// COMPAT(2027-03-22): the newer version an older computer fetched when it was asked to look: its
    /// details don't say there is one.
    staged: Option<SkillPreview>,
    /// Opened from the skill's own page, where leaving this one goes back to.
    from_skill: bool,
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

/// Add Integration's title, its field's label and its button, where it's an older computer's form.
#[derive(Clone, Default)]
struct AddWords {
    title: String,
    label: String,
    submit: String,
}

enum Sheet {
    Add(AddSheet),
    App(AppSheet),
    Form(FormSheet),
    Skill(SkillSheet),
    Update(UpdateSheet),
    Deleted,
}

/// The page's widest; two columns down to this width, one below it.
const MAX_W: f32 = 880.;
const TWO_COLUMNS: f32 = 700.;
/// The room either side of it.
const SIDES: f32 = 48.;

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
    /// Where the open page is scrolled (to the row it was opened for, #5638): each starts at its
    /// top, and the Marketplace's home keeps its own place under it.
    sheet_scroll: gpui::ScrollHandle,
    visible: bool,
    home: Home,
    search: Entity<TextField>,
    words: String,
    market: Reading<Market>,
    reachability: Reachability,
    reading: Option<Task<()>>,
    /// Reads the page again when the box said it's still completing it.
    again: Option<Task<()>>,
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
    /// The page's width as last drawn, its sides too: one column or two.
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
    import: Option<import_page::Import>,
    /// The deleted skill being brought back.
    restoring: Option<String>,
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
                this.typed(words, window, cx);
            }
            TextFieldEvent::Submit(_) => this.entered(window, cx),
            TextFieldEvent::Cancel => this.escaped(window, cx),
        })
        .detach();
        cx.subscribe_in(&search, window, |this, _, edge: &PastEdge, window, cx| this.left_field(edge, window, cx)).detach();
        Self {
            page_scroll: gpui::ScrollHandle::new(),
            client,
            visible: false,
            home: Home::new(cx),
            search,
            words: String::new(),
            market: Reading::NotYet,
            reachability: Reachability::Unanswered,
            reading: None,
            again: None,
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
            width: Rc::new(Cell::new(MAX_W + SIDES * 2.)),
            following: None,
            confirming: None,
            confirm_focus: cx.focus_handle(),
            live,
            editor: None,
            editor_title: None,
            import: None,
            restoring: None,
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
        } else {
            // (What was just added is where it belongs when the page is opened again.)
            self.home.settle();
            self.leave_add(cx);
        }
    }

    /// Hidden with something half added: what was typed stays, but no key does, nor a reply that
    /// would act on a page nobody is looking at.
    fn leave_add(&mut self, cx: &mut Context<Self>) {
        let looks = self.looks();
        let Some(Sheet::Add(sheet)) = &mut self.sheet else { return };
        if !looks {
            return self.close_sheet(cx);
        }
        sheet.saving = None;
        sheet.key.update(cx, |field, cx| field.set_text("", cx));
        sheet.clear_key(cx);
        self.working = false;
        self.sheet_problem = None;
    }

    pub fn read_again(&mut self, cx: &mut Context<Self>) {
        if self.visible {
            self.read_now(cx);
        }
    }

    /// The window's title (a skill's page: its name, beside the box's word for where it's from).
    pub fn title(&self, cx: &App) -> (SharedString, Option<SharedString>) {
        if let Some((title, beside)) = self.editor.as_ref().and_then(|(editor, _)| editor.read(cx).title(cx)) {
            return (title.into(), Some(beside.into()));
        }
        let named = |details: Option<String>, id: &str| details.or_else(|| self.page()?.row(id).map(|row| row.title.clone())).unwrap_or_else(|| id.to_owned());
        let page = match &self.sheet {
            _ if self.import.is_some() => Some("From Your Other Agents".to_owned()),
            Some(Sheet::Deleted) => Some("Recently Deleted".to_owned()),
            Some(Sheet::App(sheet)) => Some(named(sheet.details.ready().map(|details| details.told().title), &sheet.id)),
            Some(Sheet::Skill(SkillSheet { id, details, .. }) | Sheet::Update(UpdateSheet { id, details, .. })) => Some(named(details.ready().map(|details| details.told().title), id)),
            _ => None,
        };
        match page {
            Some(page) => (page.into(), Some("Marketplace".into())),
            None => ("Marketplace".into(), None),
        }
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

    /// The main computer didn't answer: the page's line says so, with Try Again.
    fn unanswered(&self) -> bool {
        matches!(&self.market, Reading::Ready(market) if market.unanswered())
    }

    fn add_action(&self) -> Option<&MarketAction> {
        self.apps_area()?.add_integration()
    }

    /// The open Add Integration sheet's title, field label and button.
    pub fn add_sheet_words(&self) -> Option<(String, String, String)> {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return None };
        Some((sheet.words.title.clone(), sheet.words.label.clone(), sheet.words.submit.clone()))
    }

    /// A listed item's status in the box's words ("Signed in on 1 of 4 computers").
    pub fn item_status(&self, id: &str) -> Option<String> {
        self.app_item(id)?.status.as_ref().map(|status| status.words.clone())
    }

    /// The open integration's sheet: its status in the box's words.
    pub fn sheet_status(&self) -> Option<String> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        let Reading::Ready(details) = &sheet.details else { return None };
        details.item.status.as_ref().map(|status| status.words.clone())
    }

    /// Integrations, with one integration's sheet open, by its id (from its token's row in the
    /// Vault, which is managed here: #5638). With `computer`, the sheet is for that computer's
    /// sign-in: its row is shown and marked, with its actions, and nothing is ticked.
    /// A sign-in under way for that computer goes on; one the open sheet had for another is canceled.
    pub fn open_integration(&mut self, id: &str, computer: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_skill_editor(cx);
        if self.still_on(id, computer) && matches!(&self.sheet, Some(Sheet::App(sheet)) if sheet.sign_in.is_some()) {
            self.reread_app(cx);
            return;
        }
        self.close_sheet(cx);
        self.open_app_on(id, computer.map(str::to_owned), window, cx);
    }

    /// A skill's page, from outside the Marketplace.
    pub fn open_skill_page(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_skill_editor(cx);
        self.close_sheet(cx);
        self.open_skill(id, window, cx);
    }

    /// Reads the page as it's asked for now, in place of any read under way; what's shown stays
    /// until it answers.
    fn read_now(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        #[cfg(feature = "stand-in")]
        let held = self.held_read.take();
        #[cfg(not(feature = "stand-in"))]
        let held: Option<async_channel::Receiver<()>> = None;
        let read = cx.background_executor().spawn(async move {
            client.marketplace(&MarketQuery::default())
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
            Ok(mut market) => {
                self.reachability = Reachability::Reached;
                // COMPAT(2027-03-22): an older computer's Kuvo lists by area.
                if market.page.is_none() && market.area("apps").is_some() && market.area("skills").is_some() {
                    market.page = Some(kuvo_box::marketplace::look::Page::from_areas(&market));
                }
                let was = self.page().cloned();
                // (The box is still completing it: read again then, as it says.)
                self.again = market.read_again_in.map(|ms| cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(ms.clamp(500, 30_000))).await;
                    this.update(cx, |this, cx| this.read_now(cx)).ok();
                }));
                self.market = Reading::Ready(market);
                self.took_page(was);
            }
            Err(error) => {
                self.reachability = Reachability::Unreachable;
                self.home.tried();
                // (What it said last stays while it can't say more.)
                if !matches!(self.market, Reading::Ready(_)) {
                    self.market = Reading::Failed(kuvo_box::accounts::said(&error));
                }
            }
        }
        cx.notify();
    }

    fn area(&self, id: &str) -> Option<&MarketArea> {
        match &self.market {
            Reading::Ready(market) => market.area(id),
            _ => None,
        }
    }

    fn apps_area(&self) -> Option<&MarketArea> {
        self.area("apps")
    }

    fn skills_area(&self) -> Option<&MarketArea> {
        self.area("skills")
    }

    /// An integration as it's listed (its logo, its state), wherever it's named.
    fn app_item(&self, id: &str) -> Option<&MarketItem> {
        self.apps_area()?.items.iter().find(|item| item.id == id)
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
        self.open_sheet(Sheet::Form(FormSheet { form, fields, picked, target, saving: None }));
        self.focus_sheet(first, window, cx);
    }

    /// Opens a page (or an older computer's form) in place of the one that's open, at its top.
    fn open_sheet(&mut self, sheet: Sheet) {
        self.sheet = Some(sheet);
        self.sheet_problem = None;
        self.sheet_again = None;
        self.sheet_settle = None;
        self.sheet_scroll.set_offset(gpui::point(px(0.), px(0.)));
    }

    /// Leaves the open page: for the skill an update was opened from, else for the page under it,
    /// as it was.
    fn close_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.import.is_some() {
            self.dismiss_import(cx);
        } else if let Some(Sheet::Update(sheet)) = self.sheet.as_ref().filter(|sheet| matches!(sheet, Sheet::Update(sheet) if sheet.from_skill)) {
            let id = sheet.id.clone();
            return self.open_skill(&id, window, cx);
        } else {
            self.close_sheet(cx);
        }
        self.resume_add(window, cx);
        window.focus(&self.home.focus, cx);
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

    /// COMPAT(2027-03-22): Add Integration, for a computer whose Kuvo can't look at links.
    pub fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.add_action().filter(|action| action.enabled).and_then(|action| action.form.as_ref()) else { return };
        let Some(input_field) = form.fields.first() else { return };
        let words = AddWords { title: form.title.clone(), label: input_field.title.clone(), submit: form.submit.clone() };
        let input = self.new_add(words, window, cx);
        self.focus_sheet(Some(input), window, cx);
    }

    /// What adding an integration takes, with nothing typed yet. Its field is what's asked about.
    fn new_add(&mut self, words: AddWords, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextField> {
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
        self.open_sheet(Sheet::Add(AddSheet {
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
        input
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
                    let title = match &this.sheet {
                        Some(Sheet::Add(sheet)) => sheet.name.read(cx).text().trim().to_owned(),
                        _ => String::new(),
                    };
                    this.close_sheet(cx);
                    this.read_now(cx);
                    if let Some(why) = added.sign_in_error.as_ref().or(added.enable_error.as_ref()) {
                        // (It's in the list, with what stopped it over it.)
                        this.show_half(Half::Yours, cx);
                        this.problem = Some(why.clone());
                        return;
                    }
                    this.added_here(added.title.clone().filter(|title| !title.is_empty()).unwrap_or(title));
                    // (Where each computer signs in on its own: its page, to sign in on all of them from.)
                    if let (Some(id), true) = (added.id.clone().filter(|_| added.kind == "web"), this.signs_in_everywhere()) {
                        this.open_app(&id, window, cx);
                        if let Some(Sheet::App(sheet)) = &mut this.sheet {
                            sheet.checklist.just_added = true;
                        }
                    } else if let (Some(id), Some(sign_in)) = (added.id.clone(), added.sign_in.clone()) {
                        this.open_app(&id, window, cx);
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

    fn open_app(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_app_on(id, None, window, cx);
    }

    fn open_app_on(&mut self, id: &str, focus: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let callback = cx.new(|cx| TextField::new(cx).in_frame().placeholder("http://localhost:…"));
        let checklist = sign_ins::Checklist { reveal: std::rc::Rc::new(std::cell::Cell::new(focus.is_some())), ..Default::default() };
        self.open_sheet(Sheet::App(AppSheet { id: id.to_owned(), details: Reading::NotYet, fields: Vec::new(), sign_in: None, callback, checklist, focus: focus.clone() }));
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
        let (installed, title) = (details.item.installed, details.item.title.clone());
        let auth = details.auth.clone().unwrap_or_default();
        let was = window.focused(cx);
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
                move |this, connected, window, cx| match connected {
                    Ok(Connected::SignIn(sign_in)) => {
                        kuvo_ui::links::open(&sign_in.opens, kuvo_ui::links::Place::SignIn, cx);
                        this.follow_sign_in(sign_in, window, cx);
                        this.read_now(cx);
                    }
                    Ok(Connected::Done { connection }) if connection.as_deref() == Some("ready") => {
                        this.leave_fields(&was, window, cx);
                        this.connected(cx);
                    }
                    Ok(Connected::Done { .. }) => this.reread_app(cx),
                    Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                },
                window,
                cx,
            ),
            "disconnect" => self.run(move |client| client.disconnect_marketplace_app(&id), |this, done, _, cx| match done {
                Ok(_) => this.reread_app(cx),
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            }, window, cx),
            "remove" => self.run(
                move |client| client.remove_marketplace_app(&id),
                move |this, done, _, cx| match done {
                    Ok(_) => this.removed(&title, None, cx),
                    Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                },
                window,
                cx,
            ),
            _ => {}
        }
    }

    fn reopen_app(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let focus = match &self.sheet {
            Some(Sheet::App(sheet)) => sheet.focus.clone(),
            _ => None,
        };
        self.open_app_on(id, focus, window, cx);
    }

    /// What was pressed or typed in is gone from the page once it's done: its keys (`was`, as it
    /// began) go to the page, or Escape would do nothing. Who is somewhere else by now stays there.
    fn leave_fields(&self, was: &Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        let now = window.focused(cx);
        if now.is_none() || now == *was || self.sheet_focus.contains_focused(window, cx) {
            window.focus(&self.sheet_focus, cx);
        }
    }

    /// Connected: the page stays, and says so once it's read again. Till then it keeps what it was
    /// waiting for, so Connect never shows for something that is.
    fn connected(&mut self, cx: &mut Context<Self>) {
        self.following = None;
        if let Some(Sheet::App(sheet)) = &mut self.sheet {
            sheet.checklist.just_added = true;
            sheet.checklist.finishing = true;
            // (A key that's been taken is the Vault's now, and nobody else's.)
            for (_, field) in &sheet.fields {
                field.update(cx, |field, cx| field.set_text("", cx));
            }
        }
        self.reread_app(cx);
    }

    /// Gone from the setup: Yours, which says so, with Undo where it can be brought back.
    fn removed(&mut self, title: &str, undo: Option<String>, cx: &mut Context<Self>) {
        self.show_half(Half::Yours, cx);
        self.home.say(format!("{title} is removed."), undo);
        self.read_now(cx);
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
                    .update(cx, |this, cx| match state {
                        Ok(state) if state.state == "connected" => {
                            this.connected(cx);
                            true
                        }
                        Ok(_) => false,
                        Err(error) => {
                            this.sheet_problem = Some(kuvo_box::accounts::said(&error));
                            if let Some(Sheet::App(sheet)) = &mut this.sheet {
                                // (The service refused: it can be tried again right here.)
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
        let was = window.focused(cx);
        self.run(
            move |client| client.finish_marketplace_sign_in(&id, &attempt, &address),
            move |this, done, window, cx| match done {
                Ok(_) => {
                    this.leave_fields(&was, window, cx);
                    this.finished_here(cx);
                }
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    // ---- Skills ----

    fn open_skill(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sheet(Sheet::Skill(SkillSheet { id: id.to_owned(), details: Reading::NotYet, file: 0, just_added: false, checking: false, checked: None }));
        self.read_skill(id.to_owned(), window, cx);
        window.focus(&self.sheet_focus, cx);
    }

    /// A skill with a newer version: what changed, shown before Update installs it.
    fn open_update(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let from_skill = matches!(&self.sheet, Some(Sheet::Skill(sheet)) if sheet.id == id);
        self.open_sheet(Sheet::Update(UpdateSheet { id: id.to_owned(), details: Reading::NotYet, opened: HashSet::new(), staged: None, from_skill }));
        self.read_skill(id.to_owned(), window, cx);
        window.focus(&self.sheet_focus, cx);
    }

    fn open_deleted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_sheet(cx);
        self.open_sheet(Sheet::Deleted);
        self.focus_sheet(None, window, cx);
    }

    /// The skill's details, where its page or its update's is still the one open.
    fn skill_details(&mut self, id: &str) -> Option<&mut Reading<SkillDetails>> {
        match &mut self.sheet {
            Some(Sheet::Skill(SkillSheet { id: open, details, .. }) | Sheet::Update(UpdateSheet { id: open, details, .. })) if open == id => Some(details),
            _ => None,
        }
    }

    fn read_skill(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = id.clone();
        self.run(
            move |client| client.marketplace_skill(&wanted),
            move |this, read, _, _| {
                if let Some(details) = this.skill_details(&id) {
                    *details = match read {
                        Ok(read) => Reading::Ready(read),
                        Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
                    };
                }
            },
            window,
            cx,
        );
    }

    /// The open skill's page read again in place, with nothing going away meanwhile.
    fn reread_skill(&mut self, id: String, cx: &mut Context<Self>) {
        let (client, wanted) = (self.client.clone(), id.clone());
        let read = cx.background_executor().spawn(async move { client.marketplace_skill(&wanted) });
        cx.spawn(async move |this, cx| {
            let Ok(read) = read.await else { return };
            this.update(cx, |this, cx| {
                if let Some(details) = this.skill_details(&id) {
                    *details = Reading::Ready(read);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Installs the newer version: exactly the one the page showed (a GitHub skill's staged
    /// preview), or the catalog's offered one.
    fn confirm_skill_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (id, details, staged) = match &self.sheet {
            Some(Sheet::Skill(SkillSheet { id, details: Reading::Ready(details), .. })) => (id.clone(), details, None),
            Some(Sheet::Update(UpdateSheet { id, details: Reading::Ready(details), staged, .. })) => (id.clone(), details, staged.as_ref().map(|staged| staged.preview.clone())),
            _ => return,
        };
        let (available, revision, source) = (details.available.clone(), details.revision.clone(), details.item.source.is_some());
        let updated = move |this: &mut Self, done: kuvo_box::Result<serde_json::Value>, window: &mut Window, cx: &mut Context<Self>| match done {
            Ok(_) => {
                this.read_now(cx);
                this.updated(window, cx);
            }
            Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
        };
        match (available, staged) {
            (Some(available), _) if !source => self.run(move |client| client.add_catalog_skill(&id, &available, revision.as_deref()), updated, window, cx),
            (available, staged) => match available.and_then(|available| available.preview).or(staged) {
                Some(preview) => self.run(move |client| client.install_skill(&preview, revision.as_deref()), updated, window, cx),
                // (What was fetched is no longer kept: fetched again, and shown before it's installed.)
                None => self.check_for_update(id, window, cx),
            },
        }
    }

    /// Updated: the skill's own page says so.
    fn updated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = match &self.sheet {
            Some(Sheet::Skill(sheet)) => sheet.id.clone(),
            Some(Sheet::Update(sheet)) => {
                let id = sheet.id.clone();
                self.open_skill(&id, window, cx);
                id
            }
            _ => return,
        };
        if let Some(Sheet::Skill(sheet)) = &mut self.sheet {
            sheet.checked = Some("Updated. Agents use the new version from their next message.".into());
            if let Reading::Ready(details) = &mut sheet.details {
                details.available = None;
                if let Some(about) = &mut details.about {
                    about.update = None;
                }
                self.reread_skill(id, cx);
            }
        }
    }

    /// Looks for a newer version now. There is one: its page. There isn't: said where it was asked.
    fn check_for_update(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Sheet::Skill(sheet)) = &mut self.sheet {
            sheet.checking = true;
            sheet.checked = None;
        }
        let of = id.clone();
        self.run(
            move |client| client.preview_skill_update(&of),
            move |this, read, window, cx| {
                if this.skill_details(&id).is_none() {
                    return;
                }
                if let Some(Sheet::Skill(sheet)) = &mut this.sheet {
                    sheet.checking = false;
                }
                match (read, &mut this.sheet) {
                    (Err(error), _) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                    (Ok(preview), Some(Sheet::Skill(sheet))) if preview.current => sheet.checked = Some("You have the newest version.".into()),
                    (Ok(preview), _) => {
                        this.open_update(&id, window, cx);
                        if let Some(Sheet::Update(sheet)) = &mut this.sheet {
                            sheet.staged = (!preview.current).then_some(preview);
                        }
                    }
                }
            },
            window,
            cx,
        );
    }

    /// Retry only the read that failed, for the computer the page was opened for.
    fn retry_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working { return; }
        match &self.sheet {
            Some(Sheet::App(sheet)) => self.reopen_app(&sheet.id.clone(), window, cx),
            Some(Sheet::Skill(SkillSheet { id, .. }) | Sheet::Update(UpdateSheet { id, .. })) => self.read_skill(id.clone(), window, cx),
            _ => {}
        }
    }

    fn skill_action(&mut self, action: &MarketAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Skill(sheet)) = &self.sheet else { return };
        let Reading::Ready(details) = &sheet.details else { return };
        let (id, revision, title) = (sheet.id.clone(), details.revision.clone(), details.told().title);
        match action.id.as_str() {
            "add" => {
                let Some(available) = details.available.clone() else { return };
                let of = id.clone();
                self.run(
                    move |client| client.add_catalog_skill(&of, &available, None),
                    move |this, done, _, cx| match done {
                        Ok(_) => {
                            if let Some(Sheet::Skill(sheet)) = this.sheet.as_mut().filter(|sheet| matches!(sheet, Sheet::Skill(sheet) if sheet.id == id)) {
                                sheet.just_added = true;
                            }
                            this.read_now(cx);
                            this.reread_skill(id, cx);
                        }
                        Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                    },
                    window,
                    cx,
                );
            }
            "remove" => {
                let of = id.clone();
                self.run(
                    move |client| client.remove_skill(&of, revision.as_deref()),
                    move |this, done, _, cx| match done {
                        Ok(_) => this.removed(&title, Some(id), cx),
                        Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                    },
                    window,
                    cx,
                );
            }
            "edit" if self.writes_skills_on_a_page() => self.open_skill_editor(Some(id), window, cx),
            "edit" => {
                if let Some(form) = action.form.clone() {
                    self.open_form(form, FormFor::Edit { id, was: revision }, window, cx);
                }
            }
            "update-preview" => self.check_for_update(id, window, cx),
            _ => {}
        }
    }

    /// An older computer's form was taken.
    fn after_form(&mut self, done: kuvo_box::Result<serde_json::Value>, cx: &mut Context<Self>) {
        match done {
            Ok(_) => {
                self.close_sheet(cx);
                self.read_now(cx);
            }
            Err(error) => self.sheet_problem = Some(kuvo_box::accounts::said(&error)),
        }
    }

    fn switch_skill(&mut self, id: String, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        // (Shown switched at once; what the box says next is what stays.)
        if let Reading::Ready(market) = &mut self.market
            && let Some(item) = market.areas.iter_mut().flat_map(|area| area.items.iter_mut()).find(|item| item.id == id && item.enabled.is_some())
        {
            item.enabled = Some(on);
            if let Some(page) = &mut market.page {
                for row in page.yours.iter_mut().chain(&mut page.browse).flat_map(|section| &mut section.rows).filter(|row| row.id == id) {
                    row.on = Some(on);
                }
            }
        }
        if let Some(Reading::Ready(details)) = self.skill_details(&id) {
            details.item.enabled = Some(on);
        }
        let busy = self.working;
        self.run(
            {
                let id = id.clone();
                move |client| client.switch_skill(&id, on)
            },
            move |this, done, _, cx| {
                if let Err(error) = done {
                    let why = Some(kuvo_box::accounts::said(&error));
                    if this.skill_details(&id).is_some() { this.sheet_problem = why } else { this.problem = why }
                }
                this.read_now(cx);
                this.reread_skill(id, cx);
            },
            window,
            cx,
        );
        // (The switch has moved already: nothing on the page is waited on for it.)
        self.working = busy;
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
                self.run(move |client| client.create_skill(&name, &description, &instructions), |this, done, _, cx| this.after_form(done, cx), window, cx);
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
        }
    }

    // ---- The page ----

    // ---- Older computers' forms ----

    /// A form's card: its title, its fields, and its foot: what went wrong, and its
    /// buttons.
    fn frame(&self, key: &'static str, width: f32, title: String, body: Vec<AnyElement>, buttons: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let danger = cx.theme().colors.danger;
        let sheet = kuvo_ui::Modal::new(key, title)
            .bars()
            .track_focus(&self.sheet_focus)
            .capture_action(cx.listener(|this, _: &kuvo_ui::text_field::Cancel, _, cx| {
                this.close_sheet(cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_sheet(cx);
                }
            }))
            .w(px(width))
            .max_h(px(680.))
            .children(body)
            .footer_start(div().debug_selector(|| "market-sheet-note".into()).flex_1().min_w_0().text_ui(TypeSize::Caption).text_color(danger).children(self.sheet_problem.clone()));
        buttons.into_iter().fold(sheet, |sheet, button| sheet.button(button)).into_any_element()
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
        Some(self.frame("market-form-sheet", width, title, body, buttons, cx))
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

    /// COMPAT(2027-03-22): Add Integration, where the computer can't look at what's pasted: the
    /// field, then what adding it takes, as the page has it.
    fn add_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return None };
        let c = cx.theme().colors.clone();
        let (input, name, words, name_taken) = (sheet.input.clone(), sheet.name.clone(), sheet.words.clone(), sheet.name_taken);
        let (command, keyed, needs_key, missing) = (sheet.kind() == Some("local"), sheet.host.is_some(), sheet.needs_key, sheet.missing_key(cx));
        let typed = !input.read(cx).text().trim().is_empty();
        let problem = sheet.check_problem.clone().filter(|_| typed);
        let field = |label: AnyElement, part: AnyElement| div().flex().flex_col().gap(space::S1).child(label).child(part);
        let mut body = vec![
            field(self.label(words.label.clone(), cx), self.input("market-add-input".into(), &input, true, cx))
                .children(problem.map(|why| div().debug_selector(|| "market-add-check-problem".into()).text_ui(TypeSize::Caption).text_color(c.text_muted).child(why)))
                .into_any_element(),
            field(self.label("Name".into(), cx), self.input("market-add-name".into(), &name, false, cx)).children((name_taken && typed).then(|| self.taken_words(cx))).into_any_element(),
        ];
        if command {
            let runs = self.runs_on(cx);
            body.push(field(self.label("Runs on".into(), cx), runs).into_any_element());
        }
        if keyed {
            let key = self.key_part(needs_key, cx);
            body.push(field(self.label("Key".into(), cx), key).into_any_element());
        }
        body.extend(self.header_part(cx));
        body.push(self.advanced_part(command, cx));
        let buttons = vec![
            self.cancel(cx),
            Button::new("market-add-submit", words.submit.clone())
                .primary()
                .loading(self.working)
                .disabled(!typed || name_taken || self.working || missing)
                .on_click(cx.listener(|this, _, window, cx| this.add_integration(window, cx)))
                .into_any_element(),
        ];
        Some(self.frame("market-add-sheet", 560., words.title, body, buttons, cx))
    }

    /// Asks first, over the page, in the box's words.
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

    /// What's asked over the page: removing something, and older computers' forms.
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
            Some(Sheet::Add(_)) if !self.looks() => self.add_sheet(cx),
            Some(Sheet::Form(_)) => self.form_sheet(cx),
            _ => None,
        }?;
        Some(crate::settings::page::sheet(card, crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_sheet(cx)), cx))
    }

    /// The page open in place of the Marketplace's home, and the bar at its foot.
    fn open_page(&mut self, cx: &mut Context<Self>) -> Option<(AnyElement, Option<AnyElement>)> {
        if self.import.is_some() {
            return self.import_page(cx);
        }
        let page = match &self.sheet {
            Some(Sheet::App(_)) => self.integration_page(cx),
            Some(Sheet::Skill(_)) => self.skill_page(cx),
            Some(Sheet::Update(_)) => self.update_page(cx),
            Some(Sheet::Deleted) => self.deleted_page(cx),
            _ => None,
        }?;
        Some((page, None))
    }

    #[cfg(feature = "stand-in")]
    /// A shot's state (`market-<state>`): a half, what the field led to, a sheet open.
    pub fn sample(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        if matches!(slug, "market-loading" | "market-failed") {
            self.market = if slug == "market-failed" { Reading::Failed("This Mac isn’t answering.".into()) } else { Reading::NotYet };
            cx.notify();
            return;
        }
        self.read_now(cx);
        match slug {
            slug if slug.starts_with("market-page-") => self.sample_page(slug, window, cx),
            slug if slug.starts_with("market-fleet-") => self.sample_fleet(slug, window, cx),
            slug if slug.starts_with("market-5571-") => self.sample_5571(slug, window, cx),
            slug if slug.starts_with("market-browse") => self.show_half(Half::Browse, cx),
            "market-search-hits" => self.type_search("re", cx),
            "market-search-none" => self.type_search("figma tokens", cx),
            "market-connect" => self.open_app("github", window, cx),
            "market-5737-sheet-checking" => self.open_app("atlassian", window, cx),
            "market-connect-oauth" => self.open_app("linear", window, cx),
            "market-skill-only-here" => self.open_skill("frontend-design", window, cx),
            "market-skill-own-version" => self.open_skill("write-changelog", window, cx),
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
            _ => {
                if let Some(text) = crate::stand_in::marketplace::looks::typed(slug) {
                    self.look_at(text.to_owned(), window, cx);
                }
            }
        }
    }

    #[cfg(feature = "stand-in")]
    /// What a shot's state does once the box has answered: ticks, reads or adds what was found.
    pub fn sample_next(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        match slug {
            "market-look-added" => self.main_action(window, cx),
            "market-look-chosen" => ["0", "4", "5"].into_iter().for_each(|row| self.choose(row, cx)),
            "market-look-read" => self.read_offer("5", window, cx),
            // (The form of a computer whose Kuvo can't look at links.)
            "market-add-link" | "market-add-command" | "market-add-taken" => {
                self.open_add(window, cx);
                let typed = match slug {
                    "market-add-link" => "https://mcp.cloudflare.com/mcp",
                    "market-add-taken" => "npx -y @modelcontextprotocol/server-filesystem ~/Projects",
                    _ => "npx -y @modelcontextprotocol/server-memory",
                };
                self.type_add(typed, cx);
            }
            slug if slug.starts_with("market-page-") => self.sample_page_next(slug, window, cx),
            _ => {}
        }
    }

    /// Escape in one of the page's fields: it's the page's, but for a name being changed.
    fn page_cancel(&mut self, _: &kuvo_ui::text_field::Cancel, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.renaming() {
            self.stop_rename(cx);
            window.focus(&self.sheet_focus, cx);
        } else {
            self.close_page(window, cx);
        }
    }

    /// Puts words in Add Integration's field, as typing does.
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if let Some((editor, _)) = &self.editor {
            return div().debug_selector(|| "marketplace".into()).relative().size_full().min_w_0().bg(c.surface).child(editor.clone());
        }
        let opened = self.open_page(cx);
        let over = opened.is_some();
        let (page, foot) = opened.unwrap_or_else(|| self.home_view(cx));
        let sheet = self.sheet_view(cx);
        let width = self.width.clone();
        let entity = cx.entity().downgrade();
        let sides = if self.narrow() { space::S6 } else { px(SIDES) };
        let column = |inside: AnyElement| div().w_full().flex().justify_center().px(sides).child(div().relative().w_full().max_w(px(MAX_W)).child(inside));
        div()
            .debug_selector(|| "marketplace".into())
            .group("marketplace")
            .relative()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(c.surface)
            .when(self.looks(), |d| d.on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| this.dropped(paths.paths(), window, cx))))
            .track_focus(&self.home.focus)
            .on_key_down(self.home_keys(cx))
            .child(
                div()
                    .id(if over { "market-page-scroll" } else { "market-scroll" })
                    .debug_selector(move || if over { "market-page-scroll" } else { "market-scroll" }.into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .map(|d| match over {
                        true => d.track_scroll(&self.sheet_scroll).track_focus(&self.sheet_focus).capture_action(cx.listener(Self::page_cancel)).on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                this.close_page(window, cx);
                            }
                        })),
                        // (A short loading view would clamp the place it was left at to zero.)
                        false => d.when(self.page().is_some(), |d| d.track_scroll(&self.page_scroll)),
                    })
                    .child(column(page).pt(if self.narrow() { space::S5 } else { px(28.) }).pb(px(48.))),
            )
            .children(foot.map(|foot| div().debug_selector(|| "market-foot-bar".into()).flex_none().w_full().border_t_1().border_color(c.border).child(column(foot))))
            // The page's width: one column or two (drawn again when it changes).
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let now = f32::from(bounds.size.width);
                        if (width.get() - now).abs() > 0.5 {
                            width.set(now);
                            entity.update(cx, |_, cx| cx.notify()).ok();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(self.drop_target(cx))
            .children(sheet)
    }
}

fn slug(words: &str) -> String {
    words.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-")
}
