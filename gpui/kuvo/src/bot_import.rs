//! Bring Your Bots Over: one page, in Bots (and full-window in the first run), for people bringing
//! their bots over from other bot apps. Every fact is the box's of the computer holding the sources
//! (docs/architecture/bot-import.md): the sources it found, its preview grouped by app with each
//! bot's standing, chips and quiet line, how each bot came out, and Still to do merged across the
//! bots brought over. This draws them, keeps what's picked and what's open, and sends the choice.
//!
//! Still to do stays on top while a key or channel is left: going to the Vault and back keeps the
//! page, and each row ticks itself off as the box reads it done (re-read while one isn't).
//!
//! Grok Bot has no folder, and a backup is a ZIP: "Import ZIP…" shows how to export from Grok Bot
//! and takes the ZIP it saves, previewed with the apps found. Nothing here looks in a folder on its
//! own.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, EventEmitter, ExternalPaths, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::bot_import::{self, Applied, Asked, Bot, Group, Item, ItemState, Need, NeedState, Outcome, Preview, Source, Standing, Todo};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    small::{LoadingLabel, Switch},
    theme::{radius, space},
};

use crate::areas::Reading;

/// How wide the page's column is, where the window has the room.
const WIDTH: f32 = 680.;
/// A bot's face on its card.
const FACE: f32 = 32.;
/// How often Still to do is read again while a row is left (the box works it out on each read).
const TODO_AGAIN: Duration = Duration::from_secs(2);

/// What the page asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum ImportEvent {
    /// Leave the page (in the first run: Skip for now, or Continue).
    Close,
    /// A bot it brought over, on its page.
    OpenBot(String),
    /// The Bots area (several came over).
    ViewBots,
    /// The import's computer's Vault, to add a key (the page stays).
    Vault,
    /// Marketplace › Integrations, to connect a channel again (the page stays).
    Connect,
}

/// What the page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The apps found and their bots (or, while they're read, that).
    Bots,
    /// Grok Bot's export or a backup: copy the skill, then the ZIP.
    Zip,
}

/// One of Still to do's rows as it's drawn: left to do, on its way, or done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    Todo,
    Working,
    Done,
}

pub struct BotImport {
    client: BoxClient,
    live: bool,
    /// The computer as the page names it: "this Mac", or its name.
    computer: String,
    step: Step,
    sources: Reading<Vec<Source>>,
    /// A source asked for by name (the first run's offer), previewed with those found.
    first: Option<Asked>,
    /// A ZIP picked, previewed with the apps found.
    zip: Option<String>,
    /// What the shown preview was asked of, to ask again when its token expired.
    asked: Vec<Asked>,
    previewing: bool,
    /// Something more to preview came while one was on its way (a ZIP): previewed after it.
    again: bool,
    problem: Option<String>,
    preview: Option<Preview>,
    /// The bots picked, by key.
    picked: HashSet<String>,
    /// Bots whose Details are open.
    open: HashSet<String>,
    applying: bool,
    /// The preview expired and the new one differs: said once over the bots.
    refreshed: bool,
    applied: Option<Applied>,
    /// Still to do, as the box last said it.
    todo: Todo,
    /// Still to do's rows whose button was used, till the box says they're done (or, back on the
    /// page, that they aren't).
    working: HashSet<String>,
    todo_again: Option<Task<()>>,
    /// Drawn since Still to do was last read: it's read again only while the page shows.
    drawn: bool,
    /// Its reading again waits for the page to show again.
    paused: bool,
    export_skill: Reading<String>,
    copied: bool,
    focus: FocusHandle,
    wants_focus: bool,
    scroll: ScrollHandle,
    tasks: Vec<Task<()>>,
    /// Shown in the first run: full-window, with Skip for now.
    in_first_run: bool,
}

impl EventEmitter<ImportEvent> for BotImport {}

impl Focusable for BotImport {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// "Bring 3 Bots Over" ("Bring Bots Over" with none picked).
pub fn bring_words(count: usize) -> String {
    match count {
        0 => "Bring Bots Over".into(),
        1 => "Bring 1 Bot Over".into(),
        n => format!("Bring {n} Bots Over"),
    }
}

/// The selection as the footer says it: "3 new · 1 update" (none picked: "None picked").
pub fn picked_words(new: usize, updates: usize) -> String {
    let mut parts = Vec::new();
    if new > 0 {
        parts.push(format!("{new} new"));
    }
    match updates {
        0 => {}
        1 => parts.push("1 update".into()),
        n => parts.push(format!("{n} updates")),
    }
    if parts.is_empty() { "None picked".into() } else { parts.join(" · ") }
}

/// A row's state as it's drawn.
fn row_state(need: &Need, working: bool) -> RowState {
    match need.state {
        NeedState::Done => RowState::Done,
        _ if working => RowState::Working,
        _ => RowState::Todo,
    }
}

/// One to-do row, with the shared to-do marks (`todo_list::mark`: a dashed circle to do, a spinner
/// under way, a filled check done; its words dimmed, never struck through), the bots that need it
/// after its words, and its button while it's to do. (`todo_list::rows` draws a plan's rows,
/// which have neither.)
pub fn todo_row(id: &str, state: RowState, title: SharedString, line: Option<SharedString>, button: Option<AnyElement>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let shared = match state {
        RowState::Todo => kuvo_box::todo_list::State::Pending,
        RowState::Working => kuvo_box::todo_list::State::InProgress,
        RowState::Done => kuvo_box::todo_list::State::Done,
    };
    let mark = div().size(px(16.)).flex_none().flex().items_center().justify_center().child(crate::todo_list::mark(id, shared, cx));
    let word = match state {
        RowState::Todo => "todo",
        RowState::Working => "working",
        RowState::Done => "done",
    };
    let selector = format!("{id}-{word}");
    // (What it says, for tests: "…-said-Add OPENAI_API_KEY to Vault · Herald, Sage".)
    let said = format!("{id}-said-{title}{}", line.as_ref().map(|line| format!(" · {line}")).unwrap_or_default());
    div()
        .debug_selector(move || selector)
        .flex()
        .items_center()
        .gap(space::S3)
        .py(space::S2)
        .child(mark)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(space::S1_5)
                .text_ui(TypeSize::Small)
                .child(div().debug_selector(move || said).flex_none().text_color(if state == RowState::Done { c.text_faint } else { c.text }).child(title))
                .children(line.map(|line| div().min_w_0().truncate().text_color(c.text_faint).child(format!("· {line}")))),
        )
        .children(button.filter(|_| state == RowState::Todo))
        .into_any_element()
}

/// A bot's face on its card: its own where it's in Kuvo already isn't known here, so one seeded by
/// its name, as a new bot's would be.
fn face(key: &str, cx: &App) -> AnyElement {
    let _ = cx;
    const COLORS: [&str; 9] = ["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime"];
    let seed = kuvo_ui::bot::seed_of(key);
    let shapes = kuvo_ui::bot::Shape::ALL;
    let look = kuvo_box::areas::Look {
        color: COLORS[(seed as usize) % COLORS.len()].into(),
        shape: shapes[(seed as usize / 7) % shapes.len()].name().into(),
        face: "calm".into(),
    };
    crate::bot_face::still_bot_face(key, &look, px(FACE))
}

impl BotImport {
    /// The page for `client`'s computer: the apps it found (and `first`, where asked), previewed
    /// together, and Still to do.
    pub fn new(client: BoxClient, live: bool, computer: String, first: Option<Asked>, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            client,
            live,
            computer,
            step: Step::Bots,
            sources: Reading::NotYet,
            first,
            zip: None,
            asked: Vec::new(),
            previewing: false,
            again: false,
            problem: None,
            preview: None,
            picked: HashSet::new(),
            open: HashSet::new(),
            applying: false,
            refreshed: false,
            applied: None,
            todo: Todo::default(),
            working: HashSet::new(),
            todo_again: None,
            drawn: false,
            paused: false,
            export_skill: Reading::NotYet,
            copied: false,
            focus: cx.focus_handle(),
            wants_focus: true,
            scroll: ScrollHandle::new(),
            tasks: Vec::new(),
            in_first_run: false,
        };
        page.read_sources(cx);
        page.read_todo(cx);
        page
    }

    /// It's shown in the first run.
    pub fn set_in_first_run(&mut self, in_first_run: bool) {
        self.in_first_run = in_first_run;
    }

    pub fn step(&self) -> Step {
        self.step
    }

    pub fn preview_shown(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    pub fn applied(&self) -> Option<&Applied> {
        self.applied.as_ref()
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn refreshed(&self) -> bool {
        self.refreshed
    }

    pub fn todo(&self) -> &[Need] {
        &self.todo.items
    }

    /// Whether the bot `key` is picked.
    pub fn is_picked(&self, key: &str) -> bool {
        self.picked.contains(key)
    }

    /// Runs `work` against the box: off this thread in the app, at once in tests and shots.
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let client = self.client.clone();
        if !self.live {
            let done = work(&client);
            then(self, done, cx);
            cx.notify();
            return;
        }
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| {
                then(this, done, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn read_sources(&mut self, cx: &mut Context<Self>) {
        self.run(|client| client.bot_import_sources(), |this, read, cx| {
            match read {
                Ok(sources) => {
                    this.sources = Reading::Ready(sources);
                    this.preview_all(cx);
                }
                Err(error) => this.sources = Reading::Failed(kuvo_box::accounts::said(&error)),
            }
        }, cx);
    }

    /// What to preview: the source asked for, every app found, and the ZIP picked.
    fn wanted(&self) -> Vec<Asked> {
        let mut asked: Vec<Asked> = self.first.iter().cloned().collect();
        if let Reading::Ready(sources) = &self.sources {
            for source in sources {
                if !asked.iter().any(|each| each.source == source.source) {
                    asked.push(Asked { source: source.source.clone(), path: Some(source.path.clone()) });
                }
            }
        }
        asked.extend(self.zip.clone().map(|path| Asked { source: bot_import::FILE.to_owned(), path: Some(path) }));
        asked
    }

    /// Previews every source wanted, together.
    fn preview_all(&mut self, cx: &mut Context<Self>) {
        let asked = self.wanted();
        if self.previewing {
            self.again = true;
            return;
        }
        if asked.is_empty() {
            return;
        }
        self.previewing = true;
        self.problem = None;
        let sent = asked.clone();
        self.run(move |client| client.bot_import_preview(&sent), move |this, read, cx| {
            this.previewing = false;
            match read {
                Ok(preview) => {
                    this.asked = asked;
                    this.show_preview(preview, false);
                }
                Err(error) => this.problem = Some(kuvo_box::accounts::said(&error)),
            }
            if std::mem::take(&mut this.again) {
                this.preview_all(cx);
            }
        }, cx);
    }

    /// A ZIP picked or dropped: previewed with the apps found (the box says what it holds).
    pub fn preview_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.zip = Some(path.to_string_lossy().into_owned());
        self.step = Step::Bots;
        self.preview_all(cx);
    }

    /// Shows `preview`, each bot picked as the box says it starts (or, `keep`, as it was where
    /// it's still the same bot).
    fn show_preview(&mut self, preview: Preview, keep: bool) {
        let before = self.preview.take();
        let picked = std::mem::take(&mut self.picked);
        self.picked = preview
            .bots
            .iter()
            .filter(|bot| {
                let kept = keep.then(|| before.as_ref()?.bots.iter().find(|each| each.key == bot.key && each.existing_bot == bot.existing_bot)).flatten();
                match kept {
                    Some(_) => picked.contains(&bot.key),
                    None => bot.selected,
                }
            })
            .map(|bot| bot.key.clone())
            .collect();
        self.open.retain(|key| preview.bots.iter().any(|bot| bot.key == *key));
        self.refreshed = false;
        self.preview = Some(preview);
    }

    pub fn show_zip(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Zip;
        self.problem = None;
        if matches!(self.export_skill, Reading::NotYet | Reading::Failed(_)) {
            self.run(|client| client.bot_export_skill(), |this, read, _| {
                this.export_skill = match read {
                    Ok(text) => Reading::Ready(text),
                    Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
                };
            }, cx);
        }
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Bots;
        self.problem = None;
        cx.notify();
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import".into()) });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update(cx, |this, cx| this.preview_file(path, cx)).ok();
        }));
    }

    fn copy_skill(&mut self, cx: &mut Context<Self>) {
        let Reading::Ready(text) = &self.export_skill else { return };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        self.copied = true;
        cx.notify();
    }

    /// Picks the bot `key`, or not.
    pub fn pick(&mut self, key: &str, picked: bool, cx: &mut Context<Self>) {
        if picked {
            self.picked.insert(key.to_owned());
        } else {
            self.picked.remove(key);
        }
        cx.notify();
    }

    pub fn toggle_details(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.open.remove(key) {
            self.open.insert(key.to_owned());
        }
        cx.notify();
    }

    /// The bots picked: new ones and updates.
    fn picked_bots(&self) -> Vec<&Bot> {
        self.preview.as_ref().map_or(Vec::new(), |preview| preview.bots.iter().filter(|bot| self.picked.contains(&bot.key) && bot.state != Standing::UpToDate).collect())
    }

    /// How many bots Bring Over brings.
    pub fn count(&self) -> usize {
        self.picked_bots().len()
    }

    /// The selection as the footer says it.
    pub fn picked_said(&self) -> String {
        let bots = self.picked_bots();
        let new = bots.iter().filter(|bot| bot.existing_bot.is_none()).count();
        picked_words(new, bots.len() - new)
    }

    /// Bring Over: the bots picked, sent with the preview's token. One that expired is previewed
    /// again: the same as before goes on at once; a changed one is shown, said once, to look at
    /// again. Afterwards the page is previewed again (what came over is in Kuvo now) and Still to
    /// do read.
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.clone() else { return };
        if self.applying || self.count() == 0 {
            return;
        }
        self.applying = true;
        self.problem = None;
        let choices: Vec<_> = self.picked_bots().into_iter().map(Bot::bring).collect();
        let asked = self.asked.clone();
        self.run(
            move |client| match client.bot_import_apply(&preview.token, &choices) {
                Err(error) if bot_import::expired(&error) => {
                    let again = client.bot_import_preview(&asked)?;
                    if !again.same_as(&preview) {
                        return Ok(Applying::Changed(again));
                    }
                    client.bot_import_apply(&again.token, &choices).map(Applying::Done)
                }
                done => done.map(Applying::Done),
            },
            |this, done, cx| {
                this.applying = false;
                match done {
                    Ok(Applying::Done(applied)) => {
                        this.applied = Some(applied);
                        this.read_todo(cx);
                        this.preview_all(cx);
                    }
                    Ok(Applying::Changed(again)) => {
                        this.show_preview(again, true);
                        this.refreshed = true;
                    }
                    Err(error) => this.problem = Some(kuvo_box::accounts::said(&error)),
                }
            },
            cx,
        );
    }

    /// Reads Still to do again. In the app, while it has rows (one left, or all done once, to
    /// clear), again a moment later, as long as the page shows; hidden, it waits till it shows.
    pub fn read_todo(&mut self, cx: &mut Context<Self>) {
        self.run(|client| client.bot_import_todo(), |this, read, cx| {
            let Ok(todo) = read else { return };
            this.working.retain(|id| todo.items.iter().any(|need| need.id.as_deref() == Some(id) && !need.done()));
            let more = !todo.items.is_empty();
            this.todo = todo;
            this.todo_again = (this.live && more).then(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TODO_AGAIN).await;
                    this.update(cx, |this, cx| {
                        if std::mem::take(&mut this.drawn) {
                            this.read_todo(cx);
                        } else {
                            this.paused = true;
                        }
                    })
                    .ok();
                })
            });
        }, cx);
    }

    /// A Still to do row's button: the Vault or Integrations, the page kept; the row spins till
    /// the box says it's done.
    pub fn do_need(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(need) = self.todo.items.iter().find(|need| need.id.as_deref() == Some(id)) else { return };
        let event = if need.kind == "key" { ImportEvent::Vault } else { ImportEvent::Connect };
        self.set_working(id, cx);
        cx.emit(event);
    }

    /// Still to do's row `id` is on its way (its button was used).
    pub fn set_working(&mut self, id: &str, cx: &mut Context<Self>) {
        self.working.insert(id.to_owned());
        cx.notify();
    }

    /// The page is opened (again): Still to do is read again.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.paused = false;
        self.read_todo(cx);
    }

    /// Back on the page after it was hidden a while: read again, and a row whose button was used
    /// but isn't done stops spinning (its key wasn't added, or the channel wasn't connected).
    fn resumed(&mut self, cx: &mut Context<Self>) {
        self.working.clear();
        self.shown(cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(ImportEvent::Close);
    }
}

/// What applying came to: done, or a new preview to look at.
enum Applying {
    Done(Applied),
    Changed(Preview),
}

// MARK: Drawing

impl BotImport {
    fn heading(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (title, line) = match self.step {
            Step::Bots => ("Bring Your Bots Over".to_owned(), format!("Bring your bots over from other bot apps on {}. Nothing there is changed.", self.computer)),
            Step::Zip => ("Import a ZIP".to_owned(), format!("Grok Bot keeps no folder on {}, so export your bots from it first. A backup's ZIP works the same.", self.computer)),
        };
        div()
            .flex()
            .items_start()
            .gap(space::S3)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().debug_selector(|| "import-title".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line)),
            )
            .when(!self.in_first_run, |d| d.child(Button::icon_only("import-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.close(cx)))))
            .into_any_element()
    }

    fn problem_notice(&self) -> Option<AnyElement> {
        self.problem.clone().map(|problem| div().debug_selector(|| "import-problem".into()).child(kuvo_ui::Notice::said("import-problem-notice", kuvo_ui::Tone::Error, problem)).into_any_element())
    }

    /// Still to do, pinned on top while the box says a row (its rows ticked, till it clears them).
    fn still_to_do(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.todo.items.is_empty() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let rows: Vec<AnyElement> = self
            .todo
            .items
            .iter()
            .map(|need| {
                let id = need.id.clone().unwrap_or_else(|| format!("{}:{}", need.kind, need.name));
                let state = row_state(need, self.working.contains(&id));
                let go = id.clone();
                // (Not in the first run: the Vault and Integrations are past it; each bot's page
                // has the same.)
                let button = (!self.in_first_run).then(|| Button::new(SharedString::from(format!("import-todo-{id}-go")), need.action.clone()).size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.do_need(&go, cx))).into_any_element());
                todo_row(&format!("import-todo-{id}"), state, need.title.clone().into(), need.line.clone().map(SharedString::from), button, cx)
            })
            .collect();
        let said = self.todo.said.clone().unwrap_or_default();
        Some(
            div()
                .debug_selector(|| "import-still-to-do".into())
                .flex()
                .flex_col()
                .px(space::S4)
                .py(space::S3)
                .rounded(radius::POPOVER)
                .border_1()
                .border_color(c.border)
                .bg(c.card)
                .child(div().flex().items_center().pb(space::S1).child(div().flex_1().text_ui(TypeSize::Small).medium().text_color(c.text).child("Still to do")).child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(said)))
                .children(rows)
                .into_any_element(),
        )
    }

    /// How each bot came out, after Bring Over: one row each, with Open where it's here.
    fn outcome(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let applied = self.applied.as_ref()?;
        let c = cx.theme().colors.clone();
        let rows: Vec<AnyElement> = applied
            .bots
            .iter()
            .map(|bot| {
                let (icon, color, words) = match bot.state {
                    // (With what of it didn't come, where the box says so.)
                    Outcome::Imported => (IconName::Check, c.success, bot.reason.clone().map_or("Brought over".to_owned(), |reason| format!("Brought over. {reason}"))),
                    Outcome::Updated => (IconName::Check, c.success, bot.reason.clone().map_or("Updated".to_owned(), |reason| format!("Updated. {reason}"))),
                    Outcome::Left => (IconName::Minus, c.text_faint, "Left as is".to_owned()),
                    Outcome::Failed | Outcome::Other => (IconName::Close, c.danger, format!("Didn’t come over: {}", bot.reason.clone().unwrap_or_default())),
                };
                let open = (matches!(bot.state, Outcome::Imported | Outcome::Updated) && !self.in_first_run).then(|| bot.bot_id.clone()).flatten().map(|id| {
                    Button::new(SharedString::from(format!("import-open-{}", bot.key)), "Open").ghost().size(ButtonSize::Small).on_click(cx.listener(move |_, _, _, cx| cx.emit(ImportEvent::OpenBot(id.clone()))))
                });
                let said = format!("import-done-said-{}-{words}", bot.key);
                div()
                    .debug_selector(move || said)
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .py(space::S1)
                    .child(Icon::new(icon).size(IconSize::Nav).color(color))
                    .child(div().flex_none().text_ui(TypeSize::Small).medium().text_color(c.text).child(bot.name.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(if bot.state == Outcome::Failed { c.danger } else { c.text_muted }).child(words))
                    .children(open)
                    .into_any_element()
            })
            .collect();
        Some(div().debug_selector(|| "import-outcome".into()).flex().flex_col().px(space::S4).py(space::S2).rounded(radius::POPOVER).bg(c.sunken).children(rows).into_any_element())
    }

    fn item_row(&self, item: &Item, cx: &App) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (icon, color) = match item.state {
            _ if item.have => (IconName::Check, c.text_faint),
            ItemState::Ready => (IconName::Check, c.success),
            ItemState::Skipped | ItemState::Other => (IconName::Minus, c.text_faint),
        };
        let reason = item.reason.clone();
        div()
            .flex()
            .items_start()
            .gap(space::S2)
            .py(space::S1)
            .child(div().pt(px(2.)).child(Icon::new(icon).size(IconSize::XSmall).color(color)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text).truncate().child(item.name.clone()))
                    .children(item.detail.clone().map(|detail| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(detail)))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(reason)),
            )
            .into_any_element()
    }

    /// A bot's card, in three rows aligned alike: its face, name and toggle; its chips; and, where
    /// needed, its quiet line with Details.
    fn bot_card(&self, bot: &Bot, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key = bot.key.clone();
        let standing = bot.state;
        let known = bot.existing_bot.is_some();
        let open = self.open.contains(&key);
        let toggle: AnyElement = match (standing, bot.status.clone()) {
            (Standing::UpToDate, status) => div().debug_selector({
                let key = key.clone();
                move || format!("import-{key}-up-to-date")
            }).flex_none().text_ui(TypeSize::Small).text_color(c.text_faint).children(status).into_any_element(),
            _ => {
                let this = cx.entity().downgrade();
                let picked_key = key.clone();
                let selector = format!("import-{key}-pick-{}", if self.picked.contains(&key) { "on" } else { "off" });
                div()
                    .debug_selector(move || selector)
                    .flex_none()
                    .child(Switch::new(SharedString::from(format!("import-{key}-pick")), self.picked.contains(&key)).disabled(self.applying).on_change(move |on, _, cx| {
                        this.update(cx, |this, cx| this.pick(&picked_key, on, cx)).ok();
                    }))
                    .into_any_element()
            }
        };
        let top = div()
            .flex()
            .items_center()
            .gap(space::S3)
            .child(face(&key, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().min_w_0().truncate().text_ui(TypeSize::Body).medium().text_color(if known { c.text_muted } else { c.text }).child(bot.name.clone()))
                    .children(bot.badge.clone().map(|badge| div().flex_none().px(space::S2).rounded(kuvo_ui::theme::radius::PILL).border_1().border_color(c.border).text_ui(TypeSize::Caption).text_color(c.text_faint).child(badge))),
            )
            .child(toggle);
        let chips = (!bot.chips.is_empty()).then(|| {
            let said = format!("import-{key}-chips-{}", bot.chips.join(" · "));
            div()
                .debug_selector(move || said)
                .pl(px(FACE) + space::S3)
                .flex()
                .flex_wrap()
                .gap(space::S1_5)
                .children(bot.chips.iter().map(|chip| div().px(space::S2).py(px(2.)).rounded(kuvo_ui::theme::radius::PILL).bg(c.sunken).text_ui(TypeSize::Caption).text_color(if known { c.text_muted } else { c.text }).child(chip.clone())))
        });
        let details = {
            let key = key.clone();
            let selector = format!("import-{key}-details");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex_none()
                .flex()
                .items_center()
                .gap(space::S0_5)
                .cursor_pointer()
                .text_ui(TypeSize::Caption)
                .text_color(c.text_muted)
                .hover(|s| s.text_color(c.text))
                .child("Details")
                .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::Indicator).color(c.text_faint))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_details(&key, cx)))
        };
        let note = bot.note.clone().map(|note| {
            let said = format!("import-{}-note-{note}", bot.key);
            div().debug_selector(move || said).flex_1().min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(note)
        });
        let bottom = div().pl(px(FACE) + space::S3).flex().items_center().gap(space::S2).children(note).when(bot.note.is_none(), |d| d.child(div().flex_1())).child(details);
        let selector = format!("import-bot-{key}");
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap(space::S2)
            .px(space::S4)
            .py(space::S3)
            .rounded(radius::POPOVER)
            .border_1()
            .border_color(c.border)
            .bg(if known { c.surface } else { c.card })
            .child(top)
            .children(chips)
            .child(bottom)
            .when(open, |d| {
                d.child(
                    div()
                        .debug_selector({
                            let key = key.clone();
                            move || format!("import-{key}-items")
                        })
                        .ml(px(FACE) + space::S3)
                        .pt(space::S1)
                        .border_t_1()
                        .border_color(c.border)
                        .flex()
                        .flex_col()
                        .children(bot.items.iter().map(|item| self.item_row(item, cx))),
                )
            })
            .into_any_element()
    }

    /// An app's section: "OpenClaw · 3 bots", its history note once, new bots first and those
    /// brought over before below, quieter.
    fn group(&self, ix: usize, group: &Group, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (new, known): (Vec<&Bot>, Vec<&Bot>) = group.bots.iter().partition(|bot| bot.existing_bot.is_none());
        let title = group.title.clone();
        let said = format!("import-group-{title}");
        div()
            .debug_selector(move || said)
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .pt(if ix == 0 { px(0.) } else { space::S3 })
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(title))
                    .children(group.history.clone().map(|history| {
                        let said = format!("import-history-{history}");
                        div().debug_selector(move || said).text_ui(TypeSize::Caption).text_color(c.text_faint).child(history)
                    })),
            )
            .children(group.problem.clone().map(|problem| kuvo_ui::Notice::said(SharedString::from(format!("import-group-{ix}-problem")), kuvo_ui::Tone::Warning, problem).into_any_element()))
            .children(new.into_iter().map(|bot| self.bot_card(bot, cx)))
            .when(!known.is_empty(), |d| d.child(div().h(space::S1)))
            .children(known.into_iter().map(|bot| self.bot_card(bot, cx)))
            .into_any_element()
    }

    /// The quiet way to a ZIP.
    fn zip_link(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div()
            .flex()
            .items_center()
            .gap(space::S1)
            .text_ui(TypeSize::Small)
            .child(div().text_color(c.text_muted).child("From Grok Bot or a backup?"))
            .child(
                div()
                    .id("import-zip")
                    .debug_selector(|| "import-zip".into())
                    .cursor_pointer()
                    .text_color(c.accent_text)
                    .hover(|s| s.underline())
                    .child("Import ZIP…")
                    .on_click(cx.listener(|this, _, _, cx| this.show_zip(cx))),
            )
            .into_any_element()
    }

    fn bots_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut body: Vec<AnyElement> = Vec::new();
        body.extend(self.still_to_do(cx));
        body.extend(self.outcome(cx));
        if self.refreshed {
            body.push(div().debug_selector(|| "import-refreshed".into()).child(kuvo_ui::Notice::said("import-refreshed-notice", kuvo_ui::Tone::Info, "The preview was refreshed. Look it over again before bringing them over.")).into_any_element());
        }
        body.extend(self.problem_notice());
        match (&self.sources, &self.preview) {
            (Reading::Failed(why), None) => body.push(kuvo_ui::Notice::said("import-sources-failed", kuvo_ui::Tone::Error, why.clone()).into_any_element()),
            (_, Some(preview)) => {
                for (ix, group) in preview.groups.iter().enumerate() {
                    body.push(self.group(ix, group, cx));
                }
            }
            (Reading::Ready(_), None) if !self.previewing && self.wanted().is_empty() => {
                body.push(div().debug_selector(|| "import-none-found".into()).py(space::S4).text_ui(TypeSize::Small).text_color(c.text_muted).child(format!("No other bot apps were found on {}.", self.computer)).into_any_element());
            }
            _ => {}
        }
        if self.previewing || matches!(self.sources, Reading::NotYet) {
            body.push(LoadingLabel::new("import-previewing", "Reading what can come over…").compact().into_any_element());
        }
        if self.client.here() {
            body.push(div().pt(space::S2).child(self.zip_link(cx)).into_any_element());
        }
        body
    }

    fn zip_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let copy: AnyElement = match &self.export_skill {
            Reading::Failed(why) => kuvo_ui::Notice::said("import-skill-failed", kuvo_ui::Tone::Error, why.clone()).into_any_element(),
            _ => div()
                .debug_selector(|| "import-copy-skill".into())
                .child(
                    Button::new("import-copy-skill", if self.copied { "Copied" } else { "Copy the Export Skill" })
                        .icon(if self.copied { IconName::Check } else { IconName::Copy })
                        .disabled(!matches!(self.export_skill, Reading::Ready(_)))
                        .on_click(cx.listener(|this, _, _, cx| this.copy_skill(cx))),
                )
                .into_any_element(),
        };
        let top = div()
            .debug_selector(|| "import-grok-skill".into())
            .flex()
            .flex_col()
            .gap(space::S2)
            .p(space::S4)
            .rounded(radius::POPOVER)
            .border_1()
            .border_color(c.border)
            .bg(c.card)
            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("From Grok Bot"))
            .child(div().flex().child(copy))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Run it in Grok Bot. It saves a .zip file."));
        let drop = div()
            .id("import-drop")
            .debug_selector(|| "import-drop".into())
            .flex()
            .flex_col()
            .items_center()
            .gap(space::S2)
            .py(space::S8)
            .rounded(radius::POPOVER)
            .border_1()
            .border_dashed()
            .border_color(c.border_strong)
            .bg(c.sunken)
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(c.accent).bg(c.hover))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first().cloned() {
                    this.preview_file(path, cx);
                }
            }))
            .child(Icon::new(IconName::Archive).size(IconSize::Large).color(c.icon))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Drop the .zip here, or"))
            .child(Button::new("import-choose-file", "Choose File…").size(ButtonSize::Small).loading(self.previewing).on_click(cx.listener(|this, _, _, cx| this.choose_file(cx))));
        let mut body = vec![top.into_any_element(), drop.into_any_element()];
        body.extend(self.problem_notice());
        body.push(div().flex().child(Button::new("import-back", "Back").icon(IconName::ArrowLeft).ghost().on_click(cx.listener(|this, _, _, cx| this.back(cx)))).into_any_element());
        body
    }

    /// The footer: the selection said, Skip for now in the first run, and Bring Over.
    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let count = self.count();
        let summary = self.picked_said();
        let said = format!("import-picked-said-{summary}");
        // (In the first run, once something came over, the way on is Continue.)
        let leave = self.in_first_run.then(|| {
            let words = if self.applied.is_some() { "Continue" } else { "Skip for now" };
            Button::new("import-skip", words).ghost().disabled(self.applying).on_click(cx.listener(|this, _, _, cx| this.close(cx)))
        });
        div()
            .flex_none()
            .border_t_1()
            .border_color(c.border)
            .bg(c.surface)
            .flex()
            .justify_center()
            .px(space::S6)
            .py(space::S3)
            .child(
                div()
                    .w(px(WIDTH))
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(div().debug_selector(move || said).text_ui(TypeSize::Small).text_color(c.text_muted).child(summary))
                    .children(leave)
                    .child(div().flex_1())
                    .child({
                        let said = format!("import-apply-said-{}", bring_words(count));
                        div().debug_selector(move || said).child(Button::new("import-apply", bring_words(count)).primary().disabled(count == 0 || self.preview.is_none()).loading(self.applying).on_click(cx.listener(|this, _, _, cx| this.apply(cx))))
                    }),
            )
            .into_any_element()
    }
}

impl Render for BotImport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.wants_focus) {
            window.focus(&self.focus, cx);
        }
        // (Shown: Still to do is read again while it has rows; back after waiting, at once.)
        self.drawn = true;
        if self.paused {
            self.resumed(cx);
        }
        let c = cx.theme().colors.clone();
        let head = self.heading(cx);
        let body = match self.step {
            Step::Bots => self.bots_body(cx),
            Step::Zip => self.zip_body(cx),
        };
        let column = div().w(px(WIDTH)).max_w_full().flex().flex_col().gap(space::S3).pt(space::S8).pb(space::S8).child(div().pb(space::S2).child(head)).children(body);
        div()
            .id("bot-import")
            .debug_selector(|| "bot-import".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.step == Step::Zip {
                    this.back(cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(div().id("bot-import-body").debug_selector(|| "bot-import-body".into()).flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).flex().justify_center().px(space::S6).child(column))
            .when(self.step == Step::Bots, |d| d.child(self.footer(cx)))
    }
}
