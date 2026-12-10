//! Bring Your Bots Over: three steps replacing each other in place — Choose → Bringing over → Done
//! (plus Import ZIP… for Grok Bot exports and backups, and a one-bot centered card when a single
//! bot is ready to come over).
//!
//! Every fact is the box's of the computer holding the sources (docs/architecture/bot-import.md):
//! detected sources, previews with box-picked faces, chips, notes and folded up-to-date bots, and
//! background runs (`kuvo/bot-import/run`, `…/run/events`, `…/run/retry`, `…/run/done`) with live
//! Vault checks. Adding a key opens an inline modal sheet over the page and returns to
//! the same place; pressing Open goes straight to the bot's chat.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_box::bot_import::{
    self, Asked, Bot, Group, Item, ItemState, Preview, Run, RunBot, RunBotState, RunFrame,
    RunGroup, RunNeed, RunState, SharedBot, Source, Standing, UpToDate,
};
use kuvo_box::follow::{Follow, Followed};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextField, TypeSize,
    button::{Button, ButtonSize},
    small::{LoadingLabel, Switch, spinner},
    theme::{radius, space},
};

use crate::areas::Reading;

/// How wide the page's column is, where the window has the room.
const WIDTH: f32 = 680.;
/// A bot's face on its list card.
const FACE: f32 = 32.;
/// A bot's face on the single-bot centered card.
const ONE_BOT_FACE: f32 = 52.;
/// Width and height of the single-bot centered card (identical across before, during, and after).
const ONE_BOT_WIDTH: f32 = 504.;
const ONE_BOT_HEIGHT: f32 = 244.;

/// What the page asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum ImportEvent {
    /// Leave the page.
    Close,
    /// Open a finished bot's chat directly.
    OpenBot { bot: String, session: Option<String> },
}

/// Which view is shown in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Step 1: pick bots from detected apps (or single-bot card, or nothing-new state).
    Choose,
    /// Step 2 & 3: Bringing over (while `run.state == Running`) and Done (`run.state == Done`).
    Run,
    /// Grok Bot's export or a backup: copy the skill, then drop or choose the ZIP.
    Zip,
}

/// A bot's face: uses the look the box picked at preview (matching the sidebar and chat), falling
/// back to a deterministic seeded look only if an older box sent none.
pub fn bot_face(key: &str, look: Option<&Look>, size: Pixels) -> AnyElement {
    let owned;
    let face = match look {
        Some(look) => look,
        None => {
            const COLORS: [&str; 9] = ["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime"];
            let seed = kuvo_ui::bot::seed_of(key);
            let shapes = kuvo_ui::bot::Shape::ALL;
            owned = Look {
                color: COLORS[(seed as usize) % COLORS.len()].into(),
                shape: shapes[(seed as usize / 7) % shapes.len()].name().into(),
                face: "calm".into(),
            };
            &owned
        }
    };
    crate::bot_face::still_bot_face(key, face, size)
}

/// Small green check circle used on finished bot rows, nothing-new card, and one-bot done.
pub fn status_check(cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .bg(c.success.opacity(0.14))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.success))
        .into_any_element()
}

/// Small red error circle used on failed bot rows.
pub fn status_error(cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .bg(c.danger.opacity(0.14))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(IconName::Close).size(IconSize::XSmall).color(c.danger))
        .into_any_element()
}

/// Quiet small action button for a missing Vault API key ("Add OPENAI_API_KEY").
/// Used identically on finished rows during/after import, in the one-bot card, and above the bot
/// chat composer.
pub fn need_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let c = cx.theme().colors.clone();
    let id: SharedString = id.into();
    let selector = id.to_string();
    let label: SharedString = label.into();
    div()
        .id(id)
        .debug_selector(move || selector)
        .h(px(24.))
        .px(px(9.))
        .rounded(radius::NAV)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border)
        .hover(move |s| s.bg(c.hover).border_color(c.border_strong))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(space::S1_5)
        .text_ui(TypeSize::Caption)
        .medium()
        .text_color(c.text)
        .child(Icon::new(IconName::Shield).size(IconSize::XSmall).color(c.icon))
        .child(label)
        .on_click(on_click)
        .into_any_element()
}

/// Said in a needed key's place on a computer whose Kuvo is older than bots' use of Vault keys
/// (no `vault.run`): its bots couldn't use the key, so nothing offers to add it. `computer` as the
/// page names it ("this Mac", or its name).
pub fn need_waiting(id: impl Into<SharedString>, name: &str, computer: &str, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let id: SharedString = id.into();
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .text_ui(TypeSize::Caption)
        .text_color(c.text_muted)
        .child(format!("Needs {name} · Kuvo on {computer} needs to update before its bots can use keys"))
        .into_any_element()
}

/// Footer primary button label for the Choose step.
pub fn bring_words(new: usize, updates: usize) -> String {
    let total = new + updates;
    if total == 0 {
        return "Bring Over".into();
    }
    if new == 0 {
        return if updates == 1 { "Update 1 Bot".into() } else { format!("Update {updates} Bots") };
    }
    if total == 1 {
        "Bring 1 Bot Over".into()
    } else {
        format!("Bring {total} Over")
    }
}

/// The selection as the footer says it: "4 new · 1 update", "1 update", "None picked".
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

// MARK: Inline Add Key Modal (Draft 05)

/// What the inline Add Key sheet tells its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddKeyEvent {
    Saved,
    Cancelled,
}

/// Inline modal opened over the Bring Your Bots Over page (or over a bot's chat) to add a missing
/// API key directly to that computer's Vault and return to the exact same screen.
pub struct AddKeySheet {
    client: BoxClient,
    live: bool,
    computer: String,
    key_name: String,
    bots: Vec<SharedBot>,
    field: Entity<TextField>,
    revealed: bool,
    saving: bool,
    problem: Option<String>,
    /// The key as it was when it was refused.
    problem_for: Option<String>,
    wants_focus: bool,
    tasks: Vec<Task<()>>,
    _field_sub: Subscription,
}

impl EventEmitter<AddKeyEvent> for AddKeySheet {}

impl AddKeySheet {
    pub fn new(
        client: BoxClient,
        live: bool,
        computer: String,
        key_name: String,
        bots: Vec<SharedBot>,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| TextField::new(cx).bare().placeholder("Paste the key").mono().masked());
        // (Why it wasn't saved goes as the key is changed, not as the field redraws.)
        let field_sub = cx.observe(&field, |this: &mut Self, field, cx| {
            let text = field.read(cx).text().to_owned();
            if this.problem.is_some() && this.problem_for.as_deref() != Some(text.as_str()) {
                this.problem = None;
                cx.notify();
            }
        });
        Self {
            client,
            live,
            computer,
            key_name,
            bots,
            field,
            revealed: false,
            saving: false,
            problem: None,
            problem_for: None,
            wants_focus: true,
            tasks: Vec::new(),
            _field_sub: field_sub,
        }
    }

    pub fn key_name(&self) -> &str {
        &self.key_name
    }

    /// Why it wasn't saved, in the box's words, while the sheet stays.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn set_value(&mut self, text: &str, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.set_text(text, cx));
        cx.notify();
    }

    fn toggle_reveal(&mut self, cx: &mut Context<Self>) {
        self.revealed = !self.revealed;
        let masked = !self.revealed;
        self.field.update(cx, |field, cx| field.set_masked(masked, cx));
        cx.notify();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.saving {
            cx.emit(AddKeyEvent::Cancelled);
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let value = self.field.read(cx).text().trim().to_owned();
        if self.saving || value.is_empty() {
            return;
        }
        self.saving = true;
        self.problem = None;
        self.problem_for = Some(self.field.read(cx).text().to_owned());
        let client = self.client.clone();
        let name = self.key_name.clone();
        // (Exactly the bots it names, by their ids; where one has none, the Vault's own default.)
        let allow_bots: Vec<String> = self.bots.iter().map(|b| b.id.clone()).collect::<Option<_>>().unwrap_or_default();
        if !self.live {
            let res = client.bot_import_save_key(&name, &value, &allow_bots);
            self.finish_save(res, cx);
            return;
        }
        self.tasks.retain(|t| !t.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { client.bot_import_save_key(&name, &value, &allow_bots) }).await;
            this.update(cx, |this, cx| this.finish_save(res, cx)).ok();
        }));
        cx.notify();
    }

    fn finish_save(&mut self, res: kuvo_box::Result<()>, cx: &mut Context<Self>) {
        self.saving = false;
        match res {
            Ok(()) => cx.emit(AddKeyEvent::Saved),
            // (Any refusal, a 409 among them, saved nothing: the sheet stays, with the box's words.)
            Err(error) => self.problem = Some(kuvo_box::accounts::said(&error)),
        }
        cx.notify();
    }

    fn bot_pill(bot: &SharedBot, cx: &App) -> AnyElement {
        let c = cx.theme().colors.clone();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .pl(px(4.))
            .pr(px(7.))
            .py(px(1.))
            .rounded_full()
            .bg(c.sunken)
            .border_1()
            .border_color(c.border)
            .text_ui(TypeSize::Caption)
            .medium()
            .text_color(c.text)
            .child(bot_face(&bot.name, bot.look.as_ref(), px(16.)))
            .child(bot.name.clone())
            .into_any_element()
    }
}

impl Render for AddKeySheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.wants_focus) {
            let focus = self.field.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        let c = cx.theme().colors.clone();
        let empty = self.field.read(cx).text().trim().is_empty();
        let focused = self.field.read(cx).focus_handle(cx).is_focused(window);
        let eye_icon = if self.revealed { IconName::EyeOff } else { IconName::Eye };

        let mut desc = div()
            .debug_selector(|| "add-key-read-note".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(space::S1)
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(format!("Saved in your Vault on {}.", self.computer));
        // (Where one it would name has no id, the key goes to all your bots, and it says so.)
        if self.bots.is_empty() || self.bots.iter().any(|bot| bot.id.is_none()) {
            desc = desc.child("Your bots will be able to read it.");
        } else {
            let len = self.bots.len();
            for (ix, bot) in self.bots.iter().enumerate() {
                if ix + 2 == len {
                    desc = desc.child(Self::bot_pill(bot, cx)).child("and");
                } else if ix + 1 < len {
                    desc = desc.child(div().flex().items_center().child(Self::bot_pill(bot, cx)).child(","));
                } else {
                    desc = desc.child(Self::bot_pill(bot, cx));
                }
            }
            desc = desc.child("will be able to read it.");
        }

        let card = div()
            .id("add-key-card")
            .debug_selector(|| "add-key-modal".into())
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        this.cancel(cx);
                    }
                    "enter" if !event.keystroke.modifiers.modified() => {
                        cx.stop_propagation();
                        this.save(cx);
                    }
                    _ => {}
                }
            }))
            .w(px(440.))
            .max_w_full()
            .p(space::S6)
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(cx.theme().elevated_shadow())
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .debug_selector({
                        let name = self.key_name.clone();
                        move || format!("add-key-title-{name}")
                    })
                    .text_ui(TypeSize::Body)
                    .medium()
                    .text_color(c.text)
                    .child(format!("Add {}", self.key_name)),
            )
            .child(desc)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("API key"))
                    .child(
                        div()
                            .h(px(36.))
                            .px(space::S3)
                            .rounded(radius::NAV)
                            .bg(c.surface)
                            .border_1()
                            .border_color(if focused { c.accent } else { c.border_strong })
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(div().flex_1().min_w_0().child(self.field.clone()))
                            .child(
                                Button::icon_only("add-key-reveal", eye_icon, if self.revealed { "Hide" } else { "Show" })
                                    .ghost()
                                    .size(ButtonSize::Small)
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_reveal(cx))),
                            ),
                    ),
            )
            .children(self.problem.clone().map(|why| kuvo_ui::Notice::said("add-key-problem", kuvo_ui::Tone::Error, why)))
            .child(
                div()
                    .pt(space::S1_5)
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::S2)
                    .child(
                        div()
                            .debug_selector(|| "add-key-cancel".into())
                            .child(Button::new("add-key-cancel", "Cancel").disabled(self.saving).on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "add-key-save".into())
                            .child(Button::new("add-key-save", "Save Key").primary().disabled(empty || self.saving).loading(self.saving).on_click(cx.listener(|this, _, _, cx| this.save(cx)))),
                    ),
            );

        crate::overlay::sheet(
            "add-key-scrim",
            card,
            crate::overlay::closing(cx, |this, _, cx| this.cancel(cx)),
            cx,
        )
    }
}

// MARK: Bring Your Bots Over Page

pub struct BotImport {
    client: BoxClient,
    live: bool,
    /// The computer as the page names it: "this Mac", or its name.
    computer: String,
    step: Step,
    sources: Reading<Vec<Source>>,
    /// A source asked for by name, previewed with those found.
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
    /// The bots picked in Choose, by key.
    picked: HashSet<String>,
    /// Bots whose Details are expanded in Choose.
    open: HashSet<String>,
    /// Whether the folded up-to-date disclosure ("4 bots already in Kuvo") is expanded.
    folded_open: bool,
    /// Starting an import run (`POST kuvo/bot-import/apply`) is in flight.
    starting: bool,
    /// The preview expired and the new one differs: said once over Choose.
    refreshed: bool,
    /// The active or finished import run kept by the box.
    run: Option<Run>,
    /// Live stream of `kuvo/bot-import/run/events` while `Step::Run` is shown.
    _run_follow: Option<Follow<Followed<RunFrame>>>,
    _run_task: Option<Task<()>>,
    /// Inline Add Key modal open over the page (draft 05).
    add_key: Option<(Entity<AddKeySheet>, Subscription)>,
    export_skill: Reading<String>,
    copied: bool,
    focus: FocusHandle,
    wants_focus: bool,
    scroll: ScrollHandle,
    tasks: Vec<Task<()>>,
}

impl EventEmitter<ImportEvent> for BotImport {}

impl Focusable for BotImport {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BotImport {
    /// Opens Bring Your Bots Over for `client`'s computer. Checks for an active or unseen finished
    /// run first (`GET kuvo/bot-import/run?open=1`); if none, reads sources and previews Choose.
    pub fn new(client: BoxClient, live: bool, computer: String, first: Option<Asked>, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            client,
            live,
            computer,
            step: Step::Choose,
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
            folded_open: false,
            starting: false,
            refreshed: false,
            run: None,
            _run_follow: None,
            _run_task: None,
            add_key: None,
            export_skill: Reading::NotYet,
            copied: false,
            focus: cx.focus_handle(),
            wants_focus: true,
            scroll: ScrollHandle::new(),
            tasks: Vec::new(),
        };
        page.open_fresh(cx);
        page
    }

    pub fn step(&self) -> Step {
        self.step
    }

    pub fn preview_shown(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    pub fn current_run(&self) -> Option<&Run> {
        self.run.as_ref()
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn refreshed(&self) -> bool {
        self.refreshed
    }

    pub fn is_picked(&self, key: &str) -> bool {
        self.picked.contains(key)
    }

    pub fn add_key_sheet(&self) -> Option<&Entity<AddKeySheet>> {
        self.add_key.as_ref().map(|(sheet, _)| sheet)
    }

    /// Runs `work` against the box: off this thread in the app, at once in tests and shots.
    fn run_bg<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&BoxClient) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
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

    /// Fresh open: check whether the box has an active or unseen finished run (`?open=1`).
    pub fn open_fresh(&mut self, cx: &mut Context<Self>) {
        // Connect `run/events` while this page is open so the box knows the user is watching
        // before a fast run can finish and avoid firing a spurious bell notice.
        self.start_follow_run(cx);
        self.run_bg(
            |client| client.bot_import_run(true),
            |this, read, cx| match read {
                Ok(Some(run)) => {
                    this.enter_run(run, cx);
                }
                _ => {
                    this.step = Step::Choose;
                    this.read_sources(cx);
                }
            },
            cx,
        );
    }

    /// Re-reads the current run (without `?open=1`) so live Vault keys update immediately after
    /// saving a key or returning to the page.
    pub fn refresh_run(&mut self, cx: &mut Context<Self>) {
        if self.step != Step::Run {
            return;
        }
        self.run_bg(
            |client| client.bot_import_run(false),
            |this, read, cx| {
                if let Ok(Some(run)) = read {
                    this.run = Some(run);
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// The active or finished run, if any.
    pub fn run(&self) -> Option<&Run> {
        self.run.as_ref()
    }

    /// The page is shown again: resume the `run/events` stream and refresh live run needs.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.start_follow_run(cx);
        if self.step == Step::Run {
            self.refresh_run(cx);
        }
    }

    /// The page left the screen: close `run/events` so the box knows the user is elsewhere and
    /// will notify the bell if the run finishes before they return.
    pub fn hidden(&mut self) {
        self.stop_follow_run();
    }

    fn enter_run(&mut self, run: Run, cx: &mut Context<Self>) {
        self.step = Step::Run;
        self.problem = None;
        self.run = Some(run);
        self.start_follow_run(cx);
        cx.notify();
    }

    fn stop_follow_run(&mut self) {
        self._run_follow = None;
        self._run_task = None;
    }

    fn start_follow_run(&mut self, cx: &mut Context<Self>) {
        if !self.live {
            return;
        }
        if self._run_follow.is_some() {
            return;
        }
        let follow = self.client.follow_bot_import_run();
        let events = follow.updates().clone();
        self._run_follow = Some(follow);
        self._run_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let Followed::Now(frame) = event else { continue };
                let keep = this
                    .update(cx, |this, cx| {
                        if this.step == Step::Run
                            && let Some(run) = frame.run
                        {
                            this.run = Some(run);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn read_sources(&mut self, cx: &mut Context<Self>) {
        self.run_bg(
            |client| client.bot_import_sources(),
            |this, read, cx| match read {
                Ok(sources) => {
                    this.sources = Reading::Ready(sources);
                    this.preview_all(cx);
                }
                Err(error) => this.sources = Reading::Failed(kuvo_box::accounts::said(&error)),
            },
            cx,
        );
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
        self.run_bg(
            move |client| client.bot_import_preview(&sent),
            move |this, read, cx| {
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
            },
            cx,
        );
    }

    /// A ZIP picked or dropped: previewed with the apps found (the box says what it holds).
    pub fn preview_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.zip = Some(path.to_string_lossy().into_owned());
        self.step = Step::Choose;
        self.preview_all(cx);
    }

    /// Shows `preview`, each bot picked as the box says it starts (both new and updates ON by
    /// default; or, `keep`, as it was where it's still the same bot).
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
            self.run_bg(
                |client| client.bot_export_skill(),
                |this, read, _| {
                    this.export_skill = match read {
                        Ok(text) => Reading::Ready(text),
                        Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
                    };
                },
                cx,
            );
        }
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Choose;
        self.problem = None;
        cx.notify();
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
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

    pub fn toggle_folded(&mut self, cx: &mut Context<Self>) {
        self.folded_open = !self.folded_open;
        cx.notify();
    }

    /// Whether Choose uses the single-bot centered card (draft 06a).
    fn one_bot_choose(&self) -> Option<(&Group, &Bot)> {
        let preview = self.preview.as_ref()?;
        if preview.bots.len() != 1 || preview.groups.iter().any(|g| g.problem.is_some()) {
            return None;
        }
        let bot = &preview.bots[0];
        if bot.state == Standing::UpToDate {
            return None;
        }
        let group = preview.groups.iter().find(|g| g.bots.iter().any(|b| b.key == bot.key))?;
        Some((group, bot))
    }

    /// The bots picked: new ones and updates.
    fn picked_bots(&self) -> Vec<&Bot> {
        self.preview.as_ref().map_or(Vec::new(), |preview| {
            preview
                .bots
                .iter()
                .filter(|bot| self.picked.contains(&bot.key) && bot.state != Standing::UpToDate)
                .collect()
        })
    }

    fn picked_counts(&self) -> (usize, usize) {
        let bots = self.picked_bots();
        let new = bots.iter().filter(|bot| bot.existing_bot.is_none()).count();
        (new, bots.len() - new)
    }

    pub fn count(&self) -> usize {
        self.picked_bots().len()
    }

    pub fn picked_said(&self) -> String {
        let (new, updates) = self.picked_counts();
        picked_words(new, updates)
    }

    /// Starts the background import run (`POST kuvo/bot-import/apply`) and immediately replaces
    /// Choose with Bringing over (or Done if fast).
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.clone() else { return };
        let choices: Vec<_> = if let Some((_, only)) = self.one_bot_choose() {
            vec![only.bring()]
        } else {
            self.picked_bots().into_iter().map(Bot::bring).collect()
        };
        if self.starting || choices.is_empty() {
            return;
        }
        self.starting = true;
        self.problem = None;
        let asked = self.asked.clone();
        self.run_bg(
            move |client| match client.bot_import_apply(&preview.token, &choices, false) {
                Err(error) if bot_import::expired(&error) => {
                    let again = client.bot_import_preview(&asked)?;
                    if !again.same_as(&preview) {
                        return Ok(Applying::Changed(again));
                    }
                    client.bot_import_apply(&again.token, &choices, false).map(Applying::Started)
                }
                done => done.map(Applying::Started),
            },
            |this, done, cx| {
                this.starting = false;
                match done {
                    Ok(Applying::Started(run)) => {
                        this.enter_run(run, cx);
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

    /// Retries one failed bot (`POST kuvo/bot-import/run/retry`).
    pub fn retry_bot(&mut self, key: String, cx: &mut Context<Self>) {
        self.problem = None;
        self.run_bg(
            move |client| client.bot_import_retry(&key),
            |this, done, cx| match done {
                Ok(run) => this.enter_run(run, cx),
                Err(error) => this.problem = Some(kuvo_box::accounts::said(&error)),
            },
            cx,
        );
    }

    /// Pressing Done on the Done step clears the run on the box and returns to Choose (fresh
    /// preview).
    pub fn finish_done(&mut self, cx: &mut Context<Self>) {
        self.add_key = None;
        self.problem = None;
        self.run_bg(
            |client| client.bot_import_done(),
            |this, res, cx| {
                if let Err(error) = res {
                    this.problem = Some(kuvo_box::accounts::said(&error));
                    return;
                }
                this.run = None;
                this.step = Step::Choose;
                this.preview = None;
                this.read_sources(cx);
            },
            cx,
        );
    }

    /// Opens the inline Add Key modal over the page (draft 05).
    pub fn open_add_key(&mut self, need: &RunNeed, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let live = self.live;
        let computer = self.computer.clone();
        let key_name = need.name.clone();
        let bots = need.bots.clone();
        let sheet = cx.new(|cx| AddKeySheet::new(client, live, computer, key_name, bots, cx));
        let sub = cx.subscribe(&sheet, |this, _, event: &AddKeyEvent, cx| {
            this.add_key = None;
            if *event == AddKeyEvent::Saved {
                this.refresh_run(cx);
            }
            cx.notify();
        });
        self.add_key = Some((sheet, sub));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.stop_follow_run();
        cx.emit(ImportEvent::Close);
    }
}

enum Applying {
    Started(Run),
    Changed(Preview),
}

// MARK: Drawing

impl BotImport {
    fn heading(&self, title: String, subtitle: String, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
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
                    .child(div().debug_selector(|| "import-subtitle".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(subtitle)),
            )
            .child(
                Button::icon_only("import-close", IconName::Close, "Close")
                    .ghost()
                    .size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .into_any_element()
    }

    fn problem_notice(&self) -> Option<AnyElement> {
        self.problem.clone().map(|problem| {
            div()
                .debug_selector(|| "import-problem".into())
                .child(kuvo_ui::Notice::said("import-problem-notice", kuvo_ui::Tone::Error, problem))
                .into_any_element()
        })
    }

    fn item_row(&self, item: &Item, cx: &App) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (icon, color) = match item.state {
            _ if item.have => (IconName::Check, c.text_faint),
            ItemState::Ready => (IconName::Check, c.success),
            ItemState::Skipped | ItemState::Other => (IconName::Minus, c.text_faint),
        };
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
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(item.reason.clone())),
            )
            .into_any_element()
    }

    fn details_toggle(&self, key: &str, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key_owned = key.to_owned();
        let selector = format!("import-{key}-details");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex_none()
            .ml_auto()
            .flex()
            .items_center()
            .gap(space::S0_5)
            .cursor_pointer()
            .text_ui(TypeSize::Caption)
            .text_color(c.text_muted)
            .hover(move |s| s.text_color(c.text))
            .child("Details")
            .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::Indicator).color(c.text_faint))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_details(&key_owned, cx)))
            .into_any_element()
    }

    /// A bot's Choose card: face, name, optional "Already in Kuvo" badge, switch, chips, and either
    /// Details inline with chips (no empty line!) or a quiet note line with Details on the right.
    fn choose_card(&self, bot: &Bot, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key = bot.key.clone();
        let open = self.open.contains(&key);
        let picked = self.picked.contains(&key);
        let this = cx.entity().downgrade();
        let picked_key = key.clone();
        let pick_selector = format!("import-{key}-pick-{}", if picked { "on" } else { "off" });
        let toggle = div()
            .debug_selector(move || pick_selector)
            .flex_none()
            .child(Switch::new(SharedString::from(format!("import-{key}-pick")), picked).disabled(self.starting).on_change(move |on, _, cx| {
                this.update(cx, |this, cx| this.pick(&picked_key, on, cx)).ok();
            }));

        let top = div()
            .flex()
            .items_center()
            .gap(space::S3)
            .child(bot_face(&key, bot.look.as_ref(), px(FACE)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().min_w_0().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(bot.name.clone()))
                    .children(bot.badge.clone().map(|badge| {
                        div()
                            .flex_none()
                            .px(space::S2)
                            .py(px(1.))
                            .rounded(radius::PILL)
                            .border_1()
                            .border_color(c.border)
                            .text_ui(TypeSize::Caption)
                            .text_color(c.text_faint)
                            .child(badge)
                    })),
            )
            .child(toggle);

        let has_note = bot.note.is_some();
        let details = self.details_toggle(&key, open, cx);
        let chips_said = format!("import-{key}-chips-{}", bot.chips.join(" · "));
        let chips_row = div()
            .debug_selector(move || chips_said)
            .pl(px(FACE) + space::S3)
            .flex()
            .items_center()
            .flex_wrap()
            .gap(space::S1_5)
            .children(bot.chips.iter().map(|chip| {
                div()
                    .px(space::S2)
                    .py(px(2.))
                    .rounded(radius::PILL)
                    .bg(c.sunken)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text)
                    .child(chip.clone())
            }))
            .when(!has_note, |d| d.child(details));

        let bottom = bot.note.clone().map(|note| {
            let said = format!("import-{}-note-{note}", bot.key);
            div()
                .pl(px(FACE) + space::S3)
                .flex()
                .items_center()
                .gap(space::S2)
                .child(div().debug_selector(move || said).flex_1().min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(note))
                .child(self.details_toggle(&key, open, cx))
        });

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
            .bg(c.card)
            .child(top)
            .child(chips_row)
            .children(bottom)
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

    /// A group on the Choose step: only actionable bots (up-to-date bots fold below).
    fn choose_group(&self, ix: usize, group: &Group, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active: Vec<&Bot> = group.bots.iter().filter(|b| b.state != Standing::UpToDate).collect();
        if active.is_empty() && group.problem.is_none() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let title = group.choose_title.clone().unwrap_or_else(|| group.title.clone());
        let said = format!("import-group-{title}");
        Some(
            div()
                .debug_selector(move || said)
                .flex()
                .flex_col()
                .gap(space::S2)
                .pt(if ix == 0 { px(0.) } else { space::S2 })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::S0_5)
                        .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(title))
                        .children(group.choose_history.clone().map(|history| {
                            let said = format!("import-history-{history}");
                            div().debug_selector(move || said).text_ui(TypeSize::Caption).text_color(c.text_faint).child(history)
                        })),
                )
                .children(group.problem.clone().map(|problem| {
                    kuvo_ui::Notice::said(SharedString::from(format!("import-group-{ix}-problem")), kuvo_ui::Tone::Warning, problem).into_any_element()
                }))
                .children(active.into_iter().map(|bot| self.choose_card(bot, cx)))
                .into_any_element(),
        )
    }

    /// Folded up-to-date disclosure ("4 bots already in Kuvo") that expands to show their names.
    fn folded_up_to_date(&self, folded: &UpToDate, bordered: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let open = self.folded_open;
        let label = folded.label.clone();
        let selector = format!("import-folded-{label}");
        div()
            .flex()
            .flex_col()
            .when(bordered, |d| d.mt(space::S1).border_t_1().border_color(c.border))
            .child(
                div()
                    .id("import-folded-toggle")
                    .debug_selector(move || selector)
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .px(space::S1)
                    .py(if bordered { px(10.) } else { space::S1 })
                    .cursor_pointer()
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .hover(move |s| s.text_color(c.text))
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::XSmall).color(c.icon))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_folded(cx))),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .debug_selector(|| "import-folded-list".into())
                        .pl(space::S5)
                        .pb(space::S2)
                        .flex()
                        .flex_col()
                        .gap(space::S1_5)
                        .children(folded.bots.iter().map(|bot| {
                            div()
                                .flex()
                                .items_center()
                                .gap(space::S2)
                                .text_ui(TypeSize::Small)
                                .child(bot_face(&bot.key, bot.look.as_ref(), px(20.)))
                                .child(div().text_color(c.text).child(bot.name.clone()))
                                .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(bot.source_name.clone()))
                        })),
                )
            })
            .into_any_element()
    }

    /// A finished bot's needed keys: Add for each, where this computer's bots can use a key from
    /// its Vault; elsewhere what's said in its place.
    fn need_actions(&self, bot: &RunBot, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let usable = self.client.bot_import_keys_usable();
        bot.needs
            .iter()
            .map(|need| {
                if !usable {
                    return need_waiting(format!("import-need-waiting-{}-{}", bot.key, need.name), &need.name, &self.computer, cx);
                }
                let id = format!("import-need-{}-{}:{}", bot.key, need.kind, need.name);
                let need_clone = need.clone();
                need_button(
                    id,
                    need.label.clone(),
                    cx.listener(move |this, _, _, cx| {
                        if need_clone.kind == "key" {
                            this.open_add_key(&need_clone, cx);
                        }
                    }),
                    cx,
                )
            })
            .collect()
    }

    /// Unified status row used identically in Bringing over (draft 02) and Done (drafts 03, 04, 05)
    /// so finished rows never change shape!
    fn status_card(&self, bot: &RunBot, run_running: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key = bot.key.clone();
        let right: AnyElement = match bot.state {
            RunBotState::Working => div()
                .debug_selector({
                    let k = key.clone();
                    move || format!("import-run-{k}-working")
                })
                .flex_none()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(spinner(SharedString::from(format!("import-spin-{key}")), IconSize::Nav, c.accent))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(bot.status.clone().unwrap_or_else(|| "Working…".into())))
                .into_any_element(),
            RunBotState::Waiting => div()
                .debug_selector({
                    let k = key.clone();
                    move || format!("import-run-{k}-waiting")
                })
                .flex_none()
                .text_ui(TypeSize::Small)
                .text_color(c.text_faint)
                .child(bot.status.clone().unwrap_or_else(|| "Waiting".into()))
                .into_any_element(),
            RunBotState::Failed | RunBotState::Other => {
                let retry_key = key.clone();
                div()
                    .debug_selector({
                        let k = key.clone();
                        move || format!("import-run-{k}-failed")
                    })
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(status_error(cx))
                    .child(
                        div()
                            .debug_selector({
                                let k = key.clone();
                                move || format!("import-retry-{k}")
                            })
                            .child(
                                Button::new(SharedString::from(format!("import-retry-{key}")), "Try Again")
                                    .size(ButtonSize::Small)
                                    .disabled(run_running)
                                    .on_click(cx.listener(move |this, _, _, cx| this.retry_bot(retry_key.clone(), cx))),
                            ),
                    )
                    .into_any_element()
            }
            RunBotState::Imported | RunBotState::Updated => {
                let open_id = bot.bot_id.clone();
                let open_session = bot.session.clone();
                let state_word = if bot.state == RunBotState::Updated { "updated" } else { "imported" };
                div()
                    .debug_selector({
                        let k = key.clone();
                        move || format!("import-run-{k}-{state_word}")
                    })
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .children(bot.status.clone().map(|status| div().text_ui(TypeSize::Small).text_color(c.text_faint).child(status)))
                    .child(status_check(cx))
                    .children(open_id.map(|bot_id| {
                        let sel = format!("import-open-{key}");
                        div()
                            .debug_selector(move || sel)
                            .child(
                                Button::new(SharedString::from(format!("import-open-{key}")), "Open")
                                    .size(ButtonSize::Small)
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(ImportEvent::OpenBot { bot: bot_id.clone(), session: open_session.clone() });
                                    })),
                            )
                    }))
                    .into_any_element()
            }
        };

        let second_line: Option<AnyElement> = match bot.state {
            RunBotState::Failed | RunBotState::Other => bot.reason.clone().map(|reason| {
                let said = format!("import-fail-reason-{key}-{reason}");
                div()
                    .debug_selector(move || said)
                    .pl(px(FACE) + space::S3)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_muted)
                    .child(reason)
                    .into_any_element()
            }),
            RunBotState::Imported | RunBotState::Updated if !bot.needs.is_empty() => {
                let buttons = self.need_actions(bot, cx);
                Some(
                    div()
                        .pl(px(FACE) + space::S3)
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(space::S2)
                        .children(buttons)
                        .into_any_element(),
                )
            }
            RunBotState::Imported | RunBotState::Updated => bot.reason.clone().map(|note| {
                div()
                    .pl(px(FACE) + space::S3)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_faint)
                    .child(note)
                    .into_any_element()
            }),
            _ => None,
        };

        let selector = format!("import-run-bot-{key}");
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
            .bg(c.card)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(bot_face(&key, bot.look.as_ref(), px(FACE)))
                    .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(bot.name.clone()))
                    .child(right),
            )
            .children(second_line)
            .into_any_element()
    }

    fn run_group(&self, ix: usize, group: &RunGroup, run_running: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let name = group.name.clone();
        div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .pt(if ix == 0 { px(0.) } else { space::S2 })
            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(name))
            .children(group.bots.iter().map(|bot| self.status_card(bot, run_running, cx)))
            .into_any_element()
    }

    /// One-bot centered card (drafts 06a, 06b, 06c): exact same width, height & position across
    /// all three states!
    fn one_bot_stage(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let (face_el, name, subline, mid, actions, below, selector): (
            AnyElement,
            String,
            AnyElement,
            AnyElement,
            AnyElement,
            Option<AnyElement>,
            &'static str,
        ) = match self.step {
            Step::Choose => {
                let (group, bot) = self.one_bot_choose()?;
                let open = self.open.contains(&bot.key);
                let sub = div()
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .child(format!("From {} on {} · Nothing there is changed.", group.name, self.computer))
                    .into_any_element();
                let chips = div()
                    .flex()
                    .flex_wrap()
                    .gap(space::S1_5)
                    .children(bot.chips.iter().map(|chip| {
                        div()
                            .px(space::S2)
                            .py(px(2.))
                            .rounded(radius::PILL)
                            .bg(c.sunken)
                            .text_ui(TypeSize::Caption)
                            .text_color(c.text)
                            .child(chip.clone())
                    }));
                let meta_bottom = div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_faint)
                    .children(bot.note.clone())
                    .child(self.details_toggle(&bot.key, open, cx));
                let mid = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(chips)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .children(group.history.clone().map(|h| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(h)))
                            .child(meta_bottom),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .pt(space::S1)
                                .border_t_1()
                                .border_color(c.border)
                                .flex()
                                .flex_col()
                                .children(bot.items.iter().map(|i| self.item_row(i, cx))),
                        )
                    })
                    .into_any_element();
                let btn_label = if bot.existing_bot.is_some() {
                    format!("Update {}", bot.name)
                } else {
                    format!("Bring {} Over", bot.name)
                };
                let actions = div()
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .debug_selector(|| "import-apply".into())
                            .child(Button::new("import-apply", btn_label).primary().loading(self.starting).on_click(cx.listener(|this, _, _, cx| this.apply(cx)))),
                    )
                    .into_any_element();
                let below = self.client.here().then(|| {
                    div().pt(space::S4).flex().justify_center().child(self.zip_link(cx)).into_any_element()
                });
                (bot_face(&bot.key, bot.look.as_ref(), px(ONE_BOT_FACE)), bot.name.clone(), sub, mid, actions, below, "import-one-bot-before")
            }
            Step::Run => {
                let run = self.run.as_ref().filter(|r| r.one_bot)?;
                let bot = run.bots.first()?;
                let source = bot.source_name.as_deref().unwrap_or("your other app");
                if run.state == RunState::Running {
                    let sub = div()
                        .text_ui(TypeSize::Small)
                        .text_color(c.text_muted)
                        .child(format!("From {source} on {}", self.computer))
                        .into_any_element();
                    let mid = div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .px(px(14.))
                                .py(px(11.))
                                .rounded(radius::NAV + px(2.))
                                .bg(c.sunken)
                                .text_ui(TypeSize::Small)
                                .text_color(c.text)
                                .child(spinner("import-one-bot-spin", IconSize::Nav, c.accent))
                                .child(run.title.clone()),
                        )
                        .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(run.subtitle.clone()))
                        .into_any_element();
                    let actions = div().h(px(36.)).into_any_element();
                    (bot_face(&bot.key, bot.look.as_ref(), px(ONE_BOT_FACE)), bot.name.clone(), sub, mid, actions, None, "import-one-bot-during")
                } else {
                    let failed = bot.state == RunBotState::Failed;
                    let sub = div()
                        .flex()
                        .items_center()
                        .gap(space::S1_5)
                        .text_ui(TypeSize::Small)
                        .medium()
                        .text_color(if failed { c.danger } else { c.success })
                        .child(if failed { status_error(cx) } else { status_check(cx) })
                        .child(run.title.clone())
                        .into_any_element();
                    let mid = if failed {
                        div()
                            .text_ui(TypeSize::Small)
                            .text_color(c.text_muted)
                            .child(bot.reason.clone().unwrap_or_default())
                            .into_any_element()
                    } else if !bot.needs.is_empty() {
                        let buttons = self.need_actions(bot, cx);
                        div().flex().items_center().flex_wrap().gap(space::S2).children(buttons).into_any_element()
                    } else {
                        div().into_any_element()
                    };
                    let primary_action = if failed {
                        let key = bot.key.clone();
                        div()
                            .debug_selector(|| "import-one-bot-retry".into())
                            .child(Button::new("import-one-bot-retry", "Try Again").primary().on_click(cx.listener(move |this, _, _, cx| this.retry_bot(key.clone(), cx))))
                            .into_any_element()
                    } else if let Some(bot_id) = bot.bot_id.clone() {
                        let session = bot.session.clone();
                        let label = format!("Open {}", bot.name);
                        div()
                            .debug_selector(|| "import-one-bot-open".into())
                            .child(Button::new("import-one-bot-open", label).primary().on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(ImportEvent::OpenBot { bot: bot_id.clone(), session: session.clone() });
                            })))
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    };
                    let actions = div()
                        .h(px(36.))
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(space::S2)
                        .child(
                            div()
                                .debug_selector(|| "import-done".into())
                                .child(Button::new("import-done", "Done").ghost().on_click(cx.listener(|this, _, _, cx| this.finish_done(cx)))),
                        )
                        .child(primary_action)
                        .into_any_element();
                    (bot_face(&bot.key, bot.look.as_ref(), px(ONE_BOT_FACE)), bot.name.clone(), sub, mid, actions, None, "import-one-bot-after")
                }
            }
            Step::Zip => return None,
        };

        let card = div()
            .debug_selector(move || selector.into())
            .w(px(ONE_BOT_WIDTH))
            .min_h(px(ONE_BOT_HEIGHT))
            .p(px(28.))
            .rounded(radius::CARD)
            .border_1()
            .border_color(c.border)
            .bg(c.card)
            .shadow(cx.theme().card_shadow())
            .flex()
            .flex_col()
            .justify_between()
            .gap(space::S4)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S4)
                    .child(face_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child(name))
                            .child(subline),
                    ),
            )
            .child(mid)
            .child(actions);

        // Keep an equal 36px slot above and below the card so the card stays at the exact same
        // vertical position whether or not "Import ZIP…" is shown underneath it.
        let slot_h = px(36.);
        Some(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px(space::S6)
                .child(
                    div()
                        .absolute()
                        .top(space::S6)
                        .right(px(28.))
                        .child(Button::icon_only("import-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.close(cx)))),
                )
                .child(div().h(slot_h))
                .child(card)
                .child(div().h(slot_h).flex().items_start().justify_center().children(below))
                .into_any_element(),
        )
    }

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

    fn choose_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut body: Vec<AnyElement> = Vec::new();
        if self.refreshed {
            body.push(
                div()
                    .debug_selector(|| "import-refreshed".into())
                    .child(kuvo_ui::Notice::said(
                        "import-refreshed-notice",
                        kuvo_ui::Tone::Info,
                        "The preview was refreshed. Look it over again before bringing them over.",
                    ))
                    .into_any_element(),
            );
        }
        body.extend(self.problem_notice());
        match (&self.sources, &self.preview) {
            (Reading::Failed(why), None) => {
                body.push(
                    kuvo_ui::CouldntLoad::new("import-sources-failed", why.clone())
                        .on_retry(cx.listener(|this, _, _, cx| {
                            this.sources = Reading::NotYet;
                            this.read_sources(cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            (_, Some(preview)) => {
                if let Some(nothing) = &preview.nothing_new {
                    body.push(
                        div()
                            .debug_selector(|| "import-nothing-new".into())
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(space::S4)
                            .py(px(14.))
                            .rounded(radius::POPOVER)
                            .border_1()
                            .border_color(c.border)
                            .bg(c.card)
                            .text_ui(TypeSize::Body)
                            .text_color(c.text)
                            .child(status_check(cx))
                            .child(nothing.clone())
                            .into_any_element(),
                    );
                    if let Some(folded) = &preview.up_to_date {
                        body.push(self.folded_up_to_date(folded, false, cx));
                    }
                } else {
                    let mut group_ix = 0;
                    for group in &preview.groups {
                        if let Some(el) = self.choose_group(group_ix, group, cx) {
                            body.push(el);
                            group_ix += 1;
                        }
                    }
                    if let Some(folded) = &preview.up_to_date {
                        body.push(self.folded_up_to_date(folded, group_ix > 0, cx));
                    }
                }
            }
            (Reading::Ready(_), None) if !self.previewing && self.wanted().is_empty() => {
                body.push(
                    kuvo_ui::Empty::new("import-none-found", format!("No other bot apps were found on {}.", self.computer)).line().into_any_element(),
                );
            }
            _ => {}
        }
        if self.previewing || matches!(self.sources, Reading::NotYet) {
            body.push(LoadingLabel::new("import-previewing", "Reading what can come over…").compact().into_any_element());
        }
        if self.client.here() {
            body.push(div().pt(space::S1_5).child(self.zip_link(cx)).into_any_element());
        }
        body
    }

    fn run_body(&self, run: &Run, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut body = Vec::new();
        body.extend(self.problem_notice());
        let running = run.state == RunState::Running;
        for (ix, group) in run.groups.iter().enumerate() {
            body.push(self.run_group(ix, group, running, cx));
        }
        body
    }

    fn zip_body(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let copy: AnyElement = match &self.export_skill {
            Reading::Failed(why) => kuvo_ui::CouldntLoad::new("import-skill-failed", why.clone()).on_retry(cx.listener(|this, _, _, cx| this.show_zip(cx))).into_any_element(),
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

    fn footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let inner: AnyElement = match self.step {
            Step::Zip => return None,
            Step::Run => {
                let run = self.run.as_ref()?;
                if run.state == RunState::Running || run.one_bot {
                    return None;
                }
                div()
                    .w(px(WIDTH))
                    .max_w_full()
                    .flex()
                    .items_center()
                    .child(div().flex_1())
                    .child(
                        div()
                            .debug_selector(|| "import-done".into())
                            .child(Button::new("import-done", "Done").primary().on_click(cx.listener(|this, _, _, cx| this.finish_done(cx)))),
                    )
                    .into_any_element()
            }
            Step::Choose => {
                if self.one_bot_choose().is_some() {
                    return None;
                }
                if self.preview.as_ref().is_some_and(|p| p.nothing_new.is_some()) {
                    div()
                        .w(px(WIDTH))
                        .max_w_full()
                        .flex()
                        .items_center()
                        .child(div().flex_1())
                        .child(
                            div()
                                .debug_selector(|| "import-done".into())
                                .child(Button::new("import-done", "Done").primary().on_click(cx.listener(|this, _, _, cx| this.close(cx)))),
                        )
                        .into_any_element()
                } else {
                    let (new, updates) = self.picked_counts();
                    let total = new + updates;
                    let summary = picked_words(new, updates);
                    let said = format!("import-picked-said-{summary}");
                    let btn_label = bring_words(new, updates);
                    let btn_said = format!("import-apply-said-{btn_label}");
                    div()
                        .w(px(WIDTH))
                        .max_w_full()
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(div().debug_selector(move || said).text_ui(TypeSize::Small).text_color(c.text_muted).child(summary))
                        .child(div().flex_1())
                        .child(
                            div()
                                .debug_selector(move || btn_said)
                                .child(
                                    Button::new("import-apply", btn_label)
                                        .primary()
                                        .disabled(total == 0 || self.preview.is_none())
                                        .loading(self.starting)
                                        .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                                ),
                        )
                        .into_any_element()
                }
            }
        };

        Some(
            div()
                .flex_none()
                .border_t_1()
                .border_color(c.border)
                .bg(c.surface)
                .flex()
                .justify_center()
                .px(space::S6)
                .py(space::S3)
                .child(inner)
                .into_any_element(),
        )
    }
}

impl Render for BotImport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.wants_focus) {
            window.focus(&self.focus, cx);
        }
        let c = cx.theme().colors.clone();

        let main: AnyElement = if let Some(one_bot) = self.one_bot_stage(cx) {
            one_bot
        } else {
            let (title, subtitle, body) = match self.step {
                Step::Choose => (
                    "Bring Your Bots Over".to_owned(),
                    format!("Bring your bots over from other bot apps on {}. Nothing there is changed.", self.computer),
                    self.choose_body(cx),
                ),
                Step::Run => match &self.run {
                    Some(run) => (run.title.clone(), run.subtitle.clone(), self.run_body(run, cx)),
                    None => (
                        "Bring Your Bots Over".to_owned(),
                        format!("Bring your bots over from other bot apps on {}. Nothing there is changed.", self.computer),
                        Vec::new(),
                    ),
                },
                Step::Zip => (
                    "Import a ZIP".to_owned(),
                    format!("Grok Bot keeps no folder on {}, so export your bots from it first. A backup's ZIP works the same.", self.computer),
                    self.zip_body(cx),
                ),
            };
            let head = self.heading(title, subtitle, cx);
            let column = div()
                .w(px(WIDTH))
                .max_w_full()
                .flex()
                .flex_col()
                .gap(space::S3)
                .pt(space::S8)
                .pb(space::S8)
                .child(div().pb(space::S1_5).child(head))
                .children(body);
            div()
                .id("bot-import-body")
                .debug_selector(|| "bot-import-body".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .flex()
                .justify_center()
                .px(space::S6)
                .child(column)
                .into_any_element()
        };

        div()
            .id("bot-import")
            .debug_selector(|| "bot-import".into())
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if this.add_key.is_some() {
                        this.add_key = None;
                        cx.notify();
                    } else if this.step == Step::Zip {
                        this.back(cx);
                    }
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(main)
            .children(self.footer(cx))
            .children(self.add_key.as_ref().map(|(sheet, _)| sheet.clone()))
    }
}
