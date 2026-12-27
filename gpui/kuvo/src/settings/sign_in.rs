//! Signing in to an account: a sheet over Settings that offers the box's ways in, in its order and
//! its words (`kuvo/sign-in/methods`), and takes each as the engine (or the coding agents' bridge)
//! does it: a sign-in in the browser, followed through the box (`kuvo/sign-in/status`, about once
//! a second) until it ends, with a device code to enter or a code to paste back where it has one;
//! a key; or credentials the computer has already, with what their form asks. What went wrong is
//! said in the box's words.
//!
//! The steps are the Mac's (`ConnectView`): its words where it has them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    AnyElement, AppContext as _, ClipboardItem, FocusHandle, Focusable as _, KeyDownEvent, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::{BoxClient, Error};
use kuvo_box::accounts::{Attempt, BrowserReturn, Choice, FormField, FormOption, Method, Side, Status, Ways, said};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, PickerItem, PickerList, StyledType, TextField, TextFieldEvent, TypeSize,
    button::{Button, ButtonSize},
    small::Switch,
    tab_order,
    theme::space,
};
use serde_json::{Map, Value};

/// How often a sign-in under way is asked about.
pub const POLL: Duration = Duration::from_secs(1);
/// Asks in a row with no answer before it's given up on (the engine started over meanwhile).
const MISSES: u32 = 10;
/// How long to wait for confirmation after the box acknowledges a pasted code.
pub const CODE_CONFIRMATION: Duration = Duration::from_secs(20);
/// The accounts to choose from shown at once: the rest are found by searching.
pub const CHOICES_SHOWN: usize = 6;

/// The sheet closed (`signed_in`: by a sign-in that went through).
pub struct Closed {
    pub signed_in: bool,
}

/// Where a sign-in stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Reading the ways in.
    Loading,
    /// The ways in, to pick one.
    Choose,
    /// What a way asks for before it starts (Amazon Bedrock's region).
    Form(Method),
    /// A key to paste, with what its way's form asks.
    Key(Method),
    /// Waiting on the box, in these words.
    Working(String),
    /// In the browser: the page, and how it's going.
    Waiting { attempt: Attempt, status: Option<Status> },
    Done,
    Failed(String),
}

/// The options of a field drawn side by side with their words; more are in a menu.
const OPTIONS_SHOWN: usize = 5;

/// One field of a way's form, as drawn.
struct Field {
    spec: FormField,
    given: Given,
    /// The keyboard's place where its options are rows to press, and which of them it's at.
    place: FocusHandle,
    at: usize,
}

/// What it's answered with.
enum Given {
    Typed(Entity<TextField>),
    Switched(bool),
    /// One of its options, by its place among them.
    Picked(usize),
}

impl Field {
    fn text(&self) -> Option<&Entity<TextField>> {
        match &self.given {
            Given::Typed(text) => Some(text),
            Given::Switched(_) | Given::Picked(_) => None,
        }
    }

    /// Its answer now; none while nothing is typed.
    fn answer(&self, cx: &gpui::App) -> Option<Value> {
        match &self.given {
            Given::Typed(text) => Some(text.read(cx).text().trim()).filter(|text| !text.is_empty()).map(Value::from),
            Given::Switched(on) => Some(Value::Bool(*on)),
            Given::Picked(ix) => self.spec.options.get(*ix).map(|option| option.value.clone()),
        }
    }
}

pub struct SignIn {
    client: BoxClient,
    live: bool,
    side: Side,
    account: String,
    name: String,
    sheet_title: String,
    /// Whom to sign in as, over the ways in (an account your other computers have).
    note: Option<String>,
    ways: Ways,
    step: Step,
    /// "Other ways to sign in" opened.
    others: bool,
    key: Entity<TextField>,
    code: Entity<TextField>,
    /// "Paste a Code" opened, for a sign-in that may end on one.
    pasting: bool,
    /// For a sign-in on another computer: whether this computer waits for its page's return to
    /// pass it on (it then finishes by itself), or why it can't.
    browser_return: Option<BrowserReturn>,
    sending_code: bool,
    code_confirmation: Option<Task<()>>,
    /// Why a submitted code wasn't taken.
    code_error: Option<String>,
    copied: bool,
    fields: Vec<Field>,
    misses: u32,
    wants_focus: bool,
    /// Drawn in place, in the card beside its plan (the first minutes), rather than as a sheet: no
    /// card or title of its own.
    in_place: bool,
    /// What holds it in place, beside other accounts' sign-ins: it takes the keyboard from this,
    /// never from a field another one has in use.
    beside: Option<FocusHandle>,
    /// Its agent's mark, by the box's service id, beside the title.
    mark: Option<String>,
    /// Searches the accounts to choose from, where the box offers some (`Ways::choices`).
    search: Entity<TextField>,
    /// The account it was opened for, while signing in to one chosen from its: Back returns to it.
    chosen_from: Option<Origin>,
    /// The key being added, by the name its box knows it by.
    adding: Option<String>,
    /// Closed: a sign-in still starting is given up on as soon as it has started.
    closed: Arc<AtomicBool>,
    focus: FocusHandle,
    poll: Option<Task<()>>,
    work: Option<Task<()>>,
}

impl EventEmitter<Closed> for SignIn {}

/// Escape in one that's drawn in place: what holds it knows what goes with it.
pub struct PutAway;

impl EventEmitter<PutAway> for SignIn {}

/// An account the sheet signs in to, and its ways.
#[derive(Clone)]
struct Origin {
    side: Side,
    account: String,
    name: String,
    sheet_title: String,
    mark: Option<String>,
    ways: Ways,
}

impl SignIn {
    pub fn new(client: BoxClient, live: bool, side: Side, account: &str, name: &str, cx: &mut Context<Self>) -> SignIn {
        let key = cx.new(|cx| TextField::new(cx).masked().placeholder("Paste your key"));
        let code = cx.new(|cx| TextField::new(cx).placeholder("Paste the code"));
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search"));
        // Return sends what's in a field; Escape closes the sheet, as anywhere in it.
        cx.subscribe(&key, |this: &mut SignIn, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.connect_key(cx),
            TextFieldEvent::Cancel => this.escape(cx),
            TextFieldEvent::Changed => {}
        })
        .detach();
        cx.subscribe(&code, |this: &mut SignIn, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.send_code(cx),
            TextFieldEvent::Cancel => this.escape(cx),
            TextFieldEvent::Changed => {}
        })
        .detach();
        // Return takes the first account found.
        cx.subscribe(&search, |this: &mut SignIn, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => {
                if let Some(first) = this.found(cx).into_iter().next() {
                    this.choose_account(first, cx);
                }
            }
            TextFieldEvent::Cancel => this.escape(cx),
            TextFieldEvent::Changed => cx.notify(),
        })
        .detach();
        SignIn {
            client,
            live,
            side,
            account: account.to_owned(),
            name: name.to_owned(),
            sheet_title: String::new(),
            note: None,
            ways: Ways::default(),
            step: Step::Loading,
            others: false,
            key,
            code,
            pasting: false,
            browser_return: None,
            sending_code: false,
            code_confirmation: None,
            code_error: None,
            copied: false,
            fields: Vec::new(),
            misses: 0,
            wants_focus: true,
            in_place: false,
            beside: None,
            mark: None,
            search,
            chosen_from: None,
            adding: None,
            closed: Arc::new(AtomicBool::new(false)),
            focus: cx.focus_handle(),
            poll: None,
            work: None,
        }
    }

    /// The title supplied for the selected account action.
    pub fn sheet_title(mut self, title: String) -> Self {
        self.sheet_title = title;
        self
    }

    /// Whom to sign in as, said until it's done.
    pub fn note(mut self, note: Option<String>) -> Self {
        self.note = note;
        self
    }

    /// Its agent's mark beside the title (a service id the box gave, as `claude`).
    pub fn mark(mut self, service: Option<String>) -> Self {
        self.mark = service;
        self
    }

    pub fn in_place(mut self, beside: FocusHandle) -> SignIn {
        self.in_place = true;
        self.beside = Some(beside);
        self
    }

    /// Whether the keyboard is in it.
    pub(crate) fn has_keyboard(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    fn may_take_keyboard(&self, window: &Window, cx: &gpui::App) -> bool {
        self.beside.as_ref().is_none_or(|beside| beside.is_focused(window) || self.has_keyboard(window, cx) || window.focused(cx).is_none())
    }

    pub fn title(&self) -> String {
        match &self.step {
            Step::Done => format!("{} is connected", self.name),
            _ => self.sheet_title.clone(),
        }
    }

    /// Welcome can draw the wait entirely in its row when there's no code or return field.
    pub(crate) fn browser_only(&self) -> bool {
        matches!(&self.step, Step::Waiting { attempt, status }
            if !self.pasting && self.browser_return.is_none()
            && attempt.user_code.is_none() && status.as_ref().is_none_or(|status| status.user_code.is_none())
            && is_page(&attempt.url))
    }

    /// Whether it ends on something to paste here, its field open.
    pub(crate) fn pastes(&self) -> bool {
        self.pasting
    }

    pub fn step(&self) -> &Step {
        &self.step
    }

    pub fn ways(&self) -> &Ways {
        &self.ways
    }

    pub fn key_field(&self) -> &Entity<TextField> {
        &self.key
    }

    pub fn code_field(&self) -> &Entity<TextField> {
        &self.code
    }

    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search
    }

    /// The accounts to choose from that the search finds, in the box's order: every one where
    /// nothing's typed.
    pub fn found(&self, cx: &gpui::App) -> Vec<Choice> {
        let typed = self.search.read(cx).text().trim().to_lowercase();
        self.ways.choices.iter().filter(|choice| typed.is_empty() || choice.name.to_lowercase().contains(&typed) || choice.id.to_lowercase().contains(&typed)).cloned().collect()
    }

    /// An account chosen from the ways in: signed in to by its own, as the box offers them; Back
    /// returns to choosing.
    pub fn choose_account(&mut self, choice: Choice, cx: &mut Context<Self>) {
        // (Once, from the accounts to choose from: a second Return while it loads is no choice.)
        if self.step != Step::Choose || self.chosen_from.is_some() {
            return;
        }
        let origin = Origin { side: self.side, account: self.account.clone(), name: self.name.clone(), sheet_title: self.sheet_title.clone(), mark: self.mark.clone(), ways: self.ways.clone() };
        self.chosen_from = Some(origin);
        self.side = choice.side;
        self.account = choice.id;
        self.name = choice.name;
        self.sheet_title = choice.sheet_title;
        self.mark = choice.service;
        self.start(cx);
    }

    /// Runs `work` against the box (in the app off this thread; in tests and shots at once).
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut SignIn, T, &mut Context<SignIn>) + 'static, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            move || work(&client),
            move |this, done, cx| {
                then(this, done, cx);
                cx.notify();
            },
        );
        started.keep(&mut self.work);
    }

    /// Reads the ways in; with one alone, it starts at once (the Mac's).
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.wants_focus = true;
        self.step = Step::Loading;
        let (side, account) = (self.side, self.account.clone());
        self.run(
            move |client| client.sign_in_methods(side, &account),
            |this, ways, cx| match ways {
                Ok(_) if this.closed.load(Ordering::SeqCst) => {}
                Ok(ways) => {
                    this.ways = ways;
                    this.step = Step::Choose;
                    let primary: Vec<Method> = this.ways.primary().cloned().collect();
                    // Welcome's plan button takes the native account’s first browser
                    // method (the plan), ahead of console and API key alternatives.
                    let preferred = primary.iter().find(|method| this.in_place && this.side == Side::Agents && method.kind == "oauth");
                    if let Some(method) = preferred {
                        this.pick(method.clone(), cx);
                    } else if let ([only], 0) = (primary.as_slice(), this.ways.legacy().count()) {
                        this.pick(only.clone(), cx);
                    }
                }
                Err(error) => this.step = Step::Failed(said(&error)),
            },
            cx,
        );
    }

    /// A way picked: its form first where it asks for anything this app can draw.
    pub fn pick(&mut self, method: Method, cx: &mut Context<Self>) {
        self.fields = method
            .form
            .iter()
            .filter(|field| !field.hidden)
            .map(|spec| {
                let default = spec.default.as_ref();
                let given = if spec.is_switch() {
                    Given::Switched(default.and_then(Value::as_bool).unwrap_or(false))
                } else if !spec.options.is_empty() {
                    Given::Picked(spec.usual())
                } else {
                    let start = default.and_then(Value::as_str).unwrap_or_default().to_owned();
                    let placeholder = spec.placeholder.clone().unwrap_or_default();
                    let text = cx.new(|cx| {
                        let mut field = TextField::new(cx).placeholder(placeholder);
                        field.set_text(start, cx);
                        field
                    });
                    // Return goes on, as its button does; Escape closes, as anywhere in it.
                    cx.subscribe(&text, |this: &mut SignIn, _, event: &TextFieldEvent, cx| match event {
                        TextFieldEvent::Submit(_) => this.submit_form(cx),
                        TextFieldEvent::Cancel => this.escape(cx),
                        TextFieldEvent::Changed => cx.notify(),
                    })
                    .detach();
                    Given::Typed(text)
                };
                Field { spec: spec.clone(), given, place: cx.focus_handle(), at: 0 }
            })
            .collect();
        if self.fields.iter().any(|field| !field.spec.drawable()) {
            self.step = Step::Failed(format!("This way of signing in to {} isn’t in the desktop app yet.", self.name));
            return;
        }
        self.wants_focus = true;
        match method.kind.as_str() {
            "key" => {
                self.key.update(cx, |key, cx| key.set_text("", cx));
                self.step = Step::Key(method);
            }
            _ if !self.fields.is_empty() => self.step = Step::Form(method),
            _ => self.go(method, cx),
        }
        cx.notify();
    }

    /// What the form says, as the engine takes it: the fields that are asked, by what's before each.
    fn answer(&self, cx: &gpui::App) -> Map<String, Value> {
        self.asked(cx).1
    }

    /// The fields asked now, by their place in the form, and what they're answered with.
    fn asked(&self, cx: &gpui::App) -> (Vec<usize>, Map<String, Value>) {
        let (mut asked, mut answers) = (Vec::new(), Map::new());
        for (ix, field) in self.fields.iter().enumerate() {
            if field.spec.applies(&answers) {
                asked.push(ix);
                answers.extend(field.answer(cx).map(|value| (field.spec.key.clone(), value)));
            }
        }
        (asked, answers)
    }

    /// Whether everything the form must have is there.
    fn answered(&self, cx: &gpui::App) -> bool {
        let (asked, answers) = self.asked(cx);
        asked.into_iter().map(|ix| &self.fields[ix].spec).all(|spec| !spec.required || answers.contains_key(&spec.key))
    }

    /// An option picked. A field it brings with it gets the keyboard.
    pub fn pick_option(&mut self, field: usize, option: usize, cx: &mut Context<Self>) {
        let before = self.asked(cx).0;
        if let Some(field) = self.fields.get_mut(field) {
            field.given = Given::Picked(option);
        }
        self.wants_focus |= matches!(self.step, Step::Form(_)) && self.asked(cx).0.iter().any(|ix| !before.contains(ix));
        cx.notify();
    }

    /// In place, a form that asks for one of a few: a press on one is the answer.
    fn one_to_press(&self, cx: &gpui::App) -> Option<usize> {
        let asked = self.asked(cx).0;
        let [only] = asked[..] else { return None };
        (matches!(self.step, Step::Form(_)) && self.in_rows(&self.fields[only].spec)).then_some(only)
    }

    /// Whether a field's options are rows to press.
    fn in_rows(&self, spec: &FormField) -> bool {
        self.in_place && !spec.is_switch() && (1..=OPTIONS_SHOWN).contains(&spec.options.len())
    }

    /// A press on one of a field's rows: it goes on by itself where nothing else is asked then.
    fn press_option(&mut self, field: usize, option: usize, cx: &mut Context<Self>) {
        self.pick_option(field, option, cx);
        if let Some(field) = self.fields.get_mut(field) {
            field.at = option;
        }
        if self.one_to_press(cx) == Some(field) {
            self.submit_form(cx);
        }
    }

    /// Return in one of the form's fields.
    pub fn submit_form(&mut self, cx: &mut Context<Self>) {
        match self.step.clone() {
            Step::Form(method) if self.answered(cx) => self.go(method, cx),
            Step::Key(_) => self.connect_key(cx),
            _ => {}
        }
    }

    /// Starts a way that isn't a key: credentials the computer has, or a sign-in in the browser.
    pub fn go(&mut self, method: Method, cx: &mut Context<Self>) {
        let answer = self.answer(cx);
        let (side, account) = (self.side, self.account.clone());
        let id = method.id.clone().unwrap_or_default();
        if method.kind == "external" {
            self.step = Step::Working("Connecting…".into());
            self.run(move |client| client.use_external(side, &account, &id, Some(&answer)), |this, done, _| this.finished(done), cx);
            return;
        }
        self.step = Step::Working("Starting the sign-in…".into());
        let closed = self.closed.clone();
        self.run(
            move |client| {
                let started = client.start_sign_in(side, &account, &id, Some(&answer));
                // Closed while it started: given up on the engine at once, not left waiting.
                if closed.load(Ordering::SeqCst)
                    && let Ok(attempt) = &started
                {
                    client.cancel_sign_in(side, &account, &attempt.id).ok();
                }
                started
            },
            |this, started, cx| match started {
                Ok(_) if this.closed.load(Ordering::SeqCst) => {}
                Ok(attempt) => {
                    if let Some(code) = &attempt.user_code {
                        cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                        this.copied = true;
                    }
                    if is_page(&attempt.url) {
                        kuvo_ui::links::open(&attempt.url, kuvo_ui::links::Place::SignIn, cx);
                    }
                    // (One that ends on a code to paste: its field is there at once, focused. One
                    // whose page comes back through this computer: only the wait, paste a choice.)
                    this.browser_return = attempt.browser_return;
                    let waits = attempt.browser_return.is_some_and(BrowserReturn::finishes_by_itself);
                    this.pasting = attempt.mode == "code" || (!waits && (attempt.paste_address || attempt.browser_return.is_some()));
                    this.wants_focus = true;
                    this.sending_code = false;
                    this.code_confirmation = None;
                    this.step = Step::Waiting { attempt, status: None };
                    this.follow(cx);
                }
                Err(error) => this.step = Step::Failed(said(&error)),
            },
            cx,
        );
    }

    /// Asks the box how the sign-in goes, about once a second, until it ends.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.misses = 0;
        let live = self.live;
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let Ok(Some((client, side, account, attempt, heard))) = this.update(cx, |this, _| match &this.step {
                    Step::Waiting { attempt, status } => Some((this.client.clone(), this.side, this.account.clone(), attempt.id.clone(), status.clone())),
                    _ => None,
                }) else {
                    break;
                };
                let ask = move || client.sign_in_status(side, &account, &attempt, heard.as_ref());
                let status = if live { cx.background_executor().spawn(async move { ask() }).await } else { ask() };
                let going = this.update(cx, |this, cx| this.heard(status, cx)).unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    /// What the box said of the sign-in: whether to keep asking.
    fn heard(&mut self, status: kuvo_box::Result<Status>, cx: &mut Context<Self>) -> bool {
        let Step::Waiting { attempt, status: shown } = &mut self.step else { return false };
        cx.notify();
        let status = match status {
            Ok(status) => status,
            // Turned down for another reason (its engine not running, a bad ask): the box's words.
            Err(Error::Refused(refusal)) if refusal.status != 404 && refusal.status != 504 => {
                self.step = Step::Failed(refusal.message);
                return false;
            }
            Err(_) => {
                // Not heard (the engine started over and doesn't know it, it didn't answer in
                // time, or the box couldn't be reached): a while of those and it's given up on,
                // as the box says to.
                self.misses += 1;
                if self.misses >= MISSES {
                    let who = if self.side == Side::Agents { "The coding agents" } else { "The engine" };
                    self.step = Step::Failed(if self.in_place {
                        "Sign-in stopped responding. Try again.".into()
                    } else {
                        format!("{who} started over while you were signing in. Try again.")
                    });
                    return false;
                }
                return true;
            }
        };
        self.misses = 0;
        if status.is_complete() {
            self.step = Step::Done;
            return false;
        }
        if let Some(failure) = status.failure_words() {
            self.step = Step::Failed(failure);
            return false;
        }
        // A page that came after it started (an agent downloaded first): opened as it comes.
        if let Some(url) = status.url.as_ref().filter(|url| **url != attempt.url && is_page(url)) {
            attempt.url = url.clone();
            kuvo_ui::links::open(url, kuvo_ui::links::Place::SignIn, cx);
        }
        if let Some(code) = status.user_code.as_ref().filter(|code| attempt.user_code.as_ref() != Some(*code)) {
            attempt.user_code = Some(code.clone());
            cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
            self.copied = true;
        }
        // This computer stopped waiting for its page (it timed out, or the page came back and
        // wasn't taken): the field, with why.
        let waited = self.browser_return.is_some_and(BrowserReturn::finishes_by_itself);
        self.browser_return = match status.browser_return {
            Some(now) => Some(now),
            // Still under way, but its page no longer comes back through here: this computer
            // can't wait for it any more.
            None if waited => Some(BrowserReturn::CantListen),
            None => self.browser_return,
        };
        let waits = self.browser_return.is_some_and(BrowserReturn::finishes_by_itself);
        if waited && !waits && !self.pasting {
            self.pasting = true;
            self.wants_focus = true;
        }
        if status.paste_address && !attempt.paste_address {
            attempt.paste_address = true;
            if let Some(instructions) = status.instructions.clone() {
                attempt.instructions = instructions;
            }
            if !waits {
                self.pasting = true;
                self.wants_focus = true;
            }
        }
        // Its page came late, and ends on a code (the box says so now): the field, focused.
        if status.mode.as_deref() == Some("code") && attempt.mode != "code" {
            attempt.mode = "code".into();
            if let Some(instructions) = status.instructions.clone() {
                attempt.instructions = instructions;
            }
            self.pasting = true;
            self.wants_focus = true;
        }
        *shown = Some(status);
        true
    }

    /// Asks how the sign-in goes once, now, on this thread (shots, which run no clock).
    pub fn ask_now(&mut self, cx: &mut Context<Self>) {
        let Step::Waiting { attempt, status } = &self.step else { return };
        let status = self.client.sign_in_status(self.side, &self.account, &attempt.id, status.as_ref());
        self.heard(status, cx);
    }

    /// Paste the Address Instead: the field, for a sign-in that would finish by itself.
    pub(crate) fn paste_instead(&mut self, cx: &mut Context<Self>) {
        self.pasting = true;
        self.wants_focus = true;
        cx.notify();
    }

    /// Types a code into the field for one, opening it (shots).
    pub fn paste_code(&mut self, code: &str, cx: &mut Context<Self>) {
        self.pasting = true;
        self.code.update(cx, |field, cx| field.set_text(code, cx));
        cx.notify();
    }

    /// Connects with the key in its field.
    pub fn submit_key(&mut self, cx: &mut Context<Self>) {
        self.connect_key(cx);
    }

    /// Sends the code in its field.
    pub fn submit_code(&mut self, cx: &mut Context<Self>) {
        self.send_code(cx);
    }

    /// What a change came to: signed in, or why not.
    fn finished(&mut self, done: kuvo_box::Result<()>) {
        self.step = match done {
            Ok(()) => Step::Done,
            Err(error) => Step::Failed(said(&error)),
        };
    }

    fn connect_key(&mut self, cx: &mut Context<Self>) {
        let Step::Key(_) = &self.step else { return };
        let key = self.key.read(cx).text().trim().to_owned();
        // (One at a time: Cancel gives up the one it knows of.)
        if self.adding.is_some() || key.is_empty() || !self.answered(cx) {
            return;
        }
        let answer = self.answer(cx);
        let (side, account) = (self.side, self.account.clone());
        self.key.update(cx, |field, cx| {
            field.set_error(None, cx);
            field.set_disabled(true, cx);
        });
        let attempt = kuvo_box::ids::added_key();
        self.adding = Some(attempt.clone());
        self.run(
            move |client| client.add_key(side, &account, &key, Some(&answer), &attempt),
            |this, done, cx| {
                this.adding = None;
                this.key.update(cx, |field, cx| field.set_disabled(false, cx));
                match done {
                    Ok(()) => this.step = Step::Done,
                    // Turned down: it stays, saying why under the field.
                    Err(error) => this.key.update(cx, |field, cx| field.set_error(Some(said(&error).into()), cx)),
                }
            },
            cx,
        );
    }

    fn send_code(&mut self, cx: &mut Context<Self>) {
        let Step::Waiting { attempt, .. } = &self.step else { return };
        let code = self.code.read(cx).text().trim().to_owned();
        if code.is_empty() || self.sending_code || self.code_confirmation.is_some() {
            return;
        }
        let (side, account, id) = (self.side, self.account.clone(), attempt.id.clone());
        let submitted = id.clone();
        let paste_address = attempt.paste_address;
        self.code_error = None;
        self.sending_code = true;
        cx.notify();
        self.run(
            move |client| {
                if paste_address {
                    client.return_sign_in_address(side, &account, &id, &code)
                } else {
                    client.complete_sign_in(side, &account, &id, &code)
                }
            },
            move |this, done, cx| {
                if !matches!(&this.step, Step::Waiting { attempt, .. } if attempt.id == submitted) {
                    return;
                }
                this.sending_code = false;
                match done {
                    Err(error) => this.code_error = Some(said(&error)),
                    Ok(()) => this.code_confirmation = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(CODE_CONFIRMATION).await;
                        this.update(cx, |this, cx| {
                            this.code_confirmation = None;
                            if matches!(&this.step, Step::Waiting { attempt, .. } if attempt.id == submitted) {
                                this.code_error = Some("This computer hasn’t confirmed the sign-in. If Kuvo on this computer is out of date, update it and try again.".into());
                            }
                            cx.notify();
                        }).ok();
                    })),
                }
            },
            cx,
        );
    }

    /// Back to the ways in; from an account's only way, or its ways, to the accounts it was chosen
    /// from.
    fn back(&mut self, cx: &mut Context<Self>) {
        self.cancel_attempt(cx);
        let at_ways = self.step == Step::Choose || self.ways.methods.len() < 2;
        if let Some(origin) = self.chosen_from.take_if(|_| at_ways) {
            let Origin { side, account, name, sheet_title, mark, ways } = origin;
            (self.side, self.account, self.name, self.sheet_title, self.mark, self.ways) = (side, account, name, sheet_title, mark, ways);
        }
        self.others = false;
        self.wants_focus = true;
        self.step = Step::Choose;
        cx.notify();
    }

    /// Whether Back goes anywhere from a way's step.
    fn goes_back(&self) -> bool {
        self.ways.methods.len() > 1 || self.chosen_from.is_some()
    }

    /// Gives a sign-in under way up, or a key being added, on the engine too.
    fn cancel_attempt(&mut self, cx: &mut Context<Self>) {
        self.poll = None;
        self.code_confirmation = None;
        let adding = self.adding.take();
        if adding.is_some() {
            self.work = None;
            self.key.update(cx, |field, cx| field.set_disabled(false, cx));
        }
        let under_way = match &self.step {
            Step::Waiting { attempt, .. } => Some(attempt.id.clone()),
            _ => adding,
        };
        if let Some(id) = under_way {
            let (client, side, account) = (self.client.clone(), self.side, self.account.clone());
            // Nothing waits on its answer: given up either way.
            if self.live {
                std::thread::spawn(move || client.cancel_sign_in(side, &account, &id).ok());
            } else {
                client.cancel_sign_in(side, &account, &id).ok();
            }
        }
    }

    /// Shown again where it's drawn in place: the keyboard goes to what it asks for.
    pub fn take_keyboard(&mut self, cx: &mut Context<Self>) {
        self.wants_focus = true;
        cx.notify();
    }

    fn escape(&mut self, cx: &mut Context<Self>) {
        if self.in_place { cx.emit(PutAway) } else { self.close(cx) }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancel_attempt(cx);
        let signed_in = self.step == Step::Done;
        cx.emit(Closed { signed_in });
    }
}

/// Why a sign-in on another computer won't finish by itself, said beside its field; none while
/// this computer waits for its page.
fn why_not_by_itself(browser_return: BrowserReturn) -> Option<String> {
    Some(match browser_return {
        BrowserReturn::Waiting => return None,
        BrowserReturn::PortBusy(port) => format!("Another app on this computer is using port {port}, so this won’t finish on its own."),
        BrowserReturn::CantListen => "This computer couldn’t wait for the page, so this won’t finish on its own.".into(),
        BrowserReturn::TimedOut => "This computer stopped waiting for the page.".into(),
        BrowserReturn::NotTaken => "The page came back, but the computer you’re signing in on didn’t take it.".into(),
    })
}

/// Only a web page is opened in the browser.
fn is_page(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// The symbol drawn beside a way, by its kind.
fn kind_icon(kind: &str) -> IconName {
    match kind {
        "key" => IconName::Pin,
        "external" => IconName::Computer,
        _ => IconName::External,
    }
}

impl Render for SignIn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if std::mem::take(&mut self.wants_focus) && self.may_take_keyboard(window, cx) {
            match &self.step {
                Step::Key(_) => window.focus(&self.key.focus_handle(cx), cx),
                Step::Form(_) => {
                    // The first still to type in, else the first.
                    let typed: Vec<_> = self.asked(cx).0.into_iter().filter_map(|ix| self.fields[ix].text()).collect();
                    let first = typed.iter().find(|text| text.read(cx).text().is_empty()).or(typed.first());
                    let rows = self.one_to_press(cx).map(|ix| self.fields[ix].place.clone());
                    let focus = first.map(|text| text.focus_handle(cx)).or(rows).unwrap_or_else(|| self.focus.clone());
                    window.focus(&focus, cx);
                }
                Step::Waiting { .. } if self.pasting => window.focus(&self.code.focus_handle(cx), cx),
                Step::Choose if !self.ways.choices.is_empty() => window.focus(&self.search.focus_handle(cx), cx),
                // The sheet itself, so Escape closes it.
                _ => window.focus(&self.focus, cx),
            }
        }
        let title = self.title();
        let mut foot = Foot::default();
        let body: Vec<AnyElement> = match self.step.clone() {
            Step::Loading => vec![working("Getting the ways to sign in…", cx)],
            Step::Choose => self.choose(&mut foot, cx),
            Step::Form(method) => self.form(method, &mut foot, window, cx),
            Step::Key(method) => self.key_step(method, &mut foot, window, cx),
            Step::Working(words) => vec![working(&words, cx)],
            Step::Waiting { attempt, status } => self.waiting(&attempt, status.as_ref(), cx),
            Step::Done => {
                foot.ahead = Some(Button::new("sign-in-done", "Done").primary().on_click(cx.listener(|this, _, _, cx| this.close(cx))));
                vec![words("Its models are now in the model picker.", cx)]
            }
            Step::Failed(why) => {
                // (One chosen from another's accounts: Back to choosing.)
                foot.back = self.chosen_from.is_some().then(|| self.back_button(cx));
                foot.ahead = Some(Button::new("sign-in-again", "Try Again").primary().on_click(cx.listener(|this, _, _, cx| this.start(cx))));
                vec![kuvo_ui::Notice::said("sign-in-failure", kuvo_ui::Tone::Error, why).into_any_element()]
            }
        };
        let sheet = div()
            .id("sign-in")
            .debug_selector(|| "sign-in".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // (In place it goes on to what holds it.)
                if event.keystroke.key == "escape" && !this.in_place {
                    this.close(cx);
                }
            }));
        if self.in_place {
            // (Its host has the way out, except once it failed.)
            let close = (matches!(self.step, Step::Failed(_)) && foot.back.is_none()).then(|| self.close_button(cx));
            let buttons: Vec<Button> = foot.back.into_iter().chain(close).chain(foot.ahead).collect();
            let buttons = (!buttons.is_empty()).then(|| div().flex().justify_end().gap(space::S2).pt(space::S1).children(buttons));
            return sheet.w_full().flex().flex_col().gap(space::S3).children(body).children(buttons);
        }
        let mark: Option<AnyElement> = if self.step == Step::Done {
            Some(Icon::new(IconName::Check).size(IconSize::Card).color(c.success).into_any_element())
        } else {
            self.mark.as_deref().and_then(kuvo_ui::icon::Mark::of_service).map(|mark| mark.size(px(16.)).into_any_element())
        };
        // (Every step can be left by its Cancel; done, there's only Done.)
        let close = (self.step != Step::Done).then(|| self.close_button(cx));
        sheet.max_w_full().child(
            kuvo_ui::Modal::new("sign-in-card", title)
                .occlude()
                .width(kuvo_ui::ModalWidth::Medium)
                .when_some(mark, |d, mark| d.title_mark(mark))
                .when_some(self.note.clone().filter(|_| self.step != Step::Done), |d, note| d.description_element(div().debug_selector(|| "sign-in-note".into()).child(note)))
                .children(body)
                .when_some(foot.back, |d, back| d.footer_start(back))
                .when_some(close, |d, close| d.button(close))
                .when_some(foot.ahead, |d, ahead| d.button(ahead)),
        )
    }
}

/// A step's buttons: back to the ways in, and the one that goes ahead.
#[derive(Default)]
struct Foot {
    back: Option<Button>,
    ahead: Option<Button>,
}

impl SignIn {
    fn back_button(&self, cx: &Context<Self>) -> Button {
        Button::new("sign-in-back", "Back").on_click(cx.listener(|this, _, _, cx| this.back(cx)))
    }

    /// Gives the sign-in up; Close once there's nothing more to give up.
    fn close_button(&self, cx: &Context<Self>) -> Button {
        let label = if matches!(self.step, Step::Failed(_)) { "Close" } else { "Cancel" };
        Button::new("sign-in-close", label).on_click(cx.listener(|this, _, _, cx| this.close(cx)))
    }

    fn choose(&mut self, foot: &mut Foot, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut out = Vec::new();
        if !self.ways.choices.is_empty() {
            out.extend(self.choices(cx));
        } else if self.ways.methods.is_empty() {
            out.push(words(&format!("There’s no way to sign in to {} from here.", self.name), cx));
        }
        let method_button = |ix: usize, method: &Method, primary: bool, cx: &mut Context<Self>| {
            let picked = method.clone();
            let button = Button::new(SharedString::from(format!("sign-in-way-{ix}")), method.label.clone()).icon(kind_icon(&method.kind)).full_width().on_click(cx.listener(move |this, _, _, cx| this.pick(picked.clone(), cx)));
            if primary { button.primary() } else { button }.into_any_element()
        };
        let primary: Vec<Method> = self.ways.primary().cloned().collect();
        for (ix, method) in primary.iter().enumerate() {
            out.push(method_button(ix, method, ix == 0, cx));
        }
        let legacy: Vec<Method> = self.ways.legacy().cloned().collect();
        if !legacy.is_empty() {
            let open = self.others;
            out.push(
                div()
                    .id("sign-in-others")
                    .debug_selector(|| "sign-in-others".into())
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .cursor_pointer()
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .child("Other ways to sign in")
                    .child(kuvo_ui::Disclosure::new(open).vertical().nav().strong())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.others = !this.others;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if open {
                for (ix, method) in legacy.iter().enumerate() {
                    out.push(method_button(primary.len() + ix, method, false, cx));
                }
            }
        }
        if !self.ways.environment.is_empty() {
            out.push(quiet(&format!("Or set {} in your shell profile.", self.ways.environment.join(" or ")), cx));
        }
        // (One chosen from another's accounts: back to choosing.)
        foot.back = self.chosen_from.is_some().then(|| self.back_button(cx));
        out
    }

    /// The accounts to choose from: a search first, then the first few it finds, each with its
    /// mark and line; the others are found by typing.
    fn choices(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let found = self.found(cx);
        let items: Vec<kuvo_ui::PickerItem> = found
            .iter()
            .take(CHOICES_SHOWN)
            .enumerate()
            .map(|(ix, choice)| {
                let chosen = choice.clone();
                let mark = if choice.side == Side::Engine && self.account == "opencode-agent" {
                    super::page::opencode_provider_mark(&choice.id, format!("sign-in-choice-{ix}-mark"))
                } else {
                    choice.service.as_deref().and_then(kuvo_ui::icon::Mark::of_service).map_or_else(
                        || kuvo_ui::Avatar::new(choice.name.clone()).size(kuvo_ui::AvatarSize::Tiny.pixels()).into_any_element(),
                        |mark| mark.size(px(16.)).into_any_element(),
                    )
                };
                PickerItem::new(SharedString::from(format!("sign-in-choice-{ix}")), choice.name.clone())
                    .leading(mark)
                    .line(choice.line.clone())
                    .trailing(kuvo_ui::OpensMark::new())
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_account(chosen.clone(), cx)))
            })
            .collect();
        let more = found.len().saturating_sub(CHOICES_SHOWN);
        vec![
            PickerList::new("sign-in-choices")
                .inline()
                // (Every one shown has room: past them, typing finds the rest.)
                .max_height(px(CHOICES_SHOWN as f32 * 44.))
                .search(kuvo_ui::SearchField::new("sign-in-search", &self.search))
                .items(items)
                .empty("Nothing found.")
                .when(more > 0, |d| d.footer(quiet(&found_by_typing(more), cx)))
                .into_any_element(),
        ]
    }

    fn fields(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        self.asked(cx)
            .0
            .into_iter()
            .map(|ix| {
                let field = &self.fields[ix];
                let name = field.spec.name();
                let selector = format!("sign-in-field-{}", field.spec.key);
                let control: AnyElement = match &field.given {
                    Given::Typed(text) => text.clone().into_any_element(),
                    Given::Picked(picked) if self.in_rows(&field.spec) => self.rows_to_press(ix, *picked, window, cx),
                    Given::Picked(picked) => self.options(ix, *picked, cx),
                    Given::Switched(on) => Switch::new(SharedString::from(format!("sign-in-field-{ix}")), *on)
                        .on_change({
                            let this = cx.entity().downgrade();
                            move |on, _, cx| {
                                this.update(cx, |this, cx| {
                                    if let Some(field) = this.fields.get_mut(ix) {
                                        field.given = Given::Switched(on);
                                    }
                                    cx.notify();
                                })
                                .ok();
                            }
                        })
                        .into_any_element(),
                };
                div()
                    .debug_selector(move || selector)
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(name))
                    .child(control)
                    .children(field.spec.description.clone().map(|description| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(description)))
                    .into_any_element()
            })
            .collect()
    }

    /// A field's few options in place: rows to press, the keyboard's there with the arrows. Which was
    /// picked is only said where more is asked than that.
    fn rows_to_press(&self, field: usize, picked: usize, window: &Window, cx: &Context<Self>) -> AnyElement {
        let Field { spec, place, at, .. } = &self.fields[field];
        let id = format!("sign-in-field-{}", spec.key);
        let open = self.one_to_press(cx) == Some(field);
        let rows = spec.options.iter().enumerate().map(|(ix, option)| {
            let row = PickerItem::new(format!("{id}-{ix}"), option.name())
                .checked(!open && ix == picked)
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over {
                        this.fields[field].at = ix;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.press_option(field, ix, cx)));
            match &option.description {
                Some(words) => row.line(words.clone()),
                None => row,
            }
        });
        let count = spec.options.len();
        div()
            .id(SharedString::from(format!("{id}-rows")))
            .track_focus(&tab_order::stop(place))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let Some(field_now) = this.fields.get_mut(field).filter(|_| !event.keystroke.modifiers.modified()) else { return };
                match event.keystroke.key.as_str() {
                    "up" => field_now.at = (field_now.at + count - 1) % count,
                    "down" => field_now.at = (field_now.at + 1) % count,
                    "enter" | "space" => {
                        let at = field_now.at;
                        this.press_option(field, at, cx);
                    }
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(PickerList::new(format!("{id}-options")).inline().spoken(spec.name()).highlighted((open || place.is_focused(window)).then_some(*at)).items(rows))
            .into_any_element()
    }

    /// A field's options: a few with their words, all in sight; more in a menu.
    fn options(&self, field: usize, picked: usize, cx: &Context<Self>) -> AnyElement {
        let spec = &self.fields[field].spec;
        let id = format!("sign-in-field-{}", spec.key);
        let this = cx.entity().downgrade();
        if spec.options.len() <= OPTIONS_SHOWN {
            let last = spec.options.len() - 1;
            let rows = spec.options.iter().enumerate().map(|(ix, option)| {
                let this = this.clone();
                kuvo_ui::OptionCard::row(format!("{id}-{ix}"), option.name(), ix == last)
                    .first(ix == 0)
                    .compact()
                    .description(option.description.clone().unwrap_or_default())
                    .selected(ix == picked)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.pick_option(field, ix, cx)).ok();
                    })
            });
            return kuvo_ui::option_list(cx).children(rows).into_any_element();
        }
        let options = spec.options.clone();
        let shown = options.get(picked).map(FormOption::name).unwrap_or_default();
        let trigger = kuvo_ui::Dropdown::new(format!("{id}-menu"), shown).min_width(px(200.));
        kuvo_ui::menu::PopoverMenu::new(SharedString::from(format!("{id}-popover")), trigger, move |_, cx| {
            let (options, this) = (options.clone(), this.clone());
            cx.new(|cx| {
                options.iter().enumerate().fold(kuvo_ui::menu::Menu::new(cx).width(px(320.)).check_at_end(), |menu, (ix, option)| {
                    let this = this.clone();
                    let entry = kuvo_ui::menu::MenuEntry::new(option.name()).checked(ix == picked).on_select(move |_, cx| {
                        this.update(cx, |this, cx| this.pick_option(field, ix, cx)).ok();
                    });
                    menu.entry(match &option.description {
                        Some(words) => entry.detail(words.clone()),
                        None => entry,
                    })
                })
            })
        })
        .into_any_element()
    }

    fn form(&mut self, method: Method, foot: &mut Foot, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let out = self.fields(window, cx);
        let answered = self.answered(cx);
        let several = self.goes_back();
        let picked = method.clone();
        foot.back = several.then(|| self.back_button(cx));
        if self.one_to_press(cx).is_some() {
            return out;
        }
        foot.ahead = Some(Button::new("sign-in-continue", "Continue").primary().disabled(!answered).on_click(cx.listener(move |this, _, _, cx| this.go(picked.clone(), cx))));
        out
    }

    fn key_step(&mut self, method: Method, foot: &mut Foot, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut out = vec![
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(method.label.clone()))
                .child(div().debug_selector(|| "sign-in-key".into()).child(self.key.clone()))
                .into_any_element(),
        ];
        out.extend(self.fields(window, cx));
        let several = self.goes_back();
        let waits = self.adding.is_some() || self.key.read(cx).text().trim().is_empty() || !self.answered(cx);
        foot.back = several.then(|| self.back_button(cx));
        foot.ahead = Some(Button::new("sign-in-connect", "Connect").primary().disabled(waits).on_click(cx.listener(|this, _, _, cx| this.connect_key(cx))));
        out
    }

    /// A sign-in under way, one design for every agent: one plain line (the box's); where it ends
    /// on a code to paste back (as the box says), the field, there at once and focused, with
    /// Continue; where it comes back by itself, only a quiet wait (with the code to enter on its
    /// page, where it has one); then one thing to do if the page didn't open.
    fn waiting(&mut self, attempt: &Attempt, status: Option<&Status>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut out = Vec::new();
        // The code its page asks for, as the box says it apart (`userCode`, when it started the
        // sign-in or in its status since): shown as it is, never read out of the page here.
        let user_code = status.and_then(|status| status.user_code.clone()).or_else(|| attempt.user_code.clone());
        let instructions = status.and_then(|status| status.instructions.clone()).filter(|words| !words.trim().is_empty()).unwrap_or_else(|| attempt.instructions.clone());
        // Its page comes back through this computer (a sign-in on another): it finishes by itself.
        let waits = !self.pasting && self.browser_return.is_some_and(BrowserReturn::finishes_by_itself);
        // It won't finish by itself: what to paste, with why under it.
        let refused = self.browser_return.is_some_and(|it| !it.finishes_by_itself()) && attempt.mode != "code";
        let line = if self.in_place && waits {
            "Finish in your browser.".to_owned()
        } else if waits {
            "Finish signing in in your browser.".to_owned()
        } else if refused {
            "Copy the last page’s address from your browser and paste it here.".to_owned()
        } else if self.pasting || user_code.is_none() {
            if instructions.trim().is_empty() { "Finish signing in on the page that opened.".to_owned() } else { instructions }
        } else {
            "Enter this code on the page that opened.".to_owned()
        };
        out.push(div().debug_selector(|| "sign-in-line".into()).child(words(&line, cx)).into_any_element());
        if let Some(why) = self.browser_return.and_then(why_not_by_itself).filter(|_| self.pasting) {
            out.push(div().debug_selector(|| "sign-in-reason".into()).child(quiet(&why, cx)).into_any_element());
        }
        if self.pasting {
            // An address to paste back, not a code its page printed.
            let address = attempt.mode != "code" && (attempt.paste_address || self.browser_return.is_some());
            let placeholder = if address { "Paste the address" } else { "Paste the code" };
            if self.code.read(cx).placeholder_text() != placeholder {
                self.code.update(cx, |field, _| field.set_placeholder(placeholder));
            }
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().debug_selector(|| "sign-in-code".into()).child(self.code.clone()))
                    .child(Button::new("sign-in-send-code", if self.sending_code { "Sending…" } else { "Continue" }).primary().disabled(self.sending_code || self.code_confirmation.is_some()).on_click(cx.listener(|this, _, _, cx| this.send_code(cx))))
                    .into_any_element(),
            );
            if self.code_confirmation.is_some() {
                out.push(working("Code sent. Checking the sign-in…", cx));
            }
            if let Some(error) = &self.code_error {
                out.push(kuvo_ui::Notice::said("sign-in-code-error", kuvo_ui::Tone::Error, error.clone()).into_any_element());
            }
        } else {
            if let Some(code) = user_code {
                let copying = code.clone();
                out.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(div().debug_selector(|| "sign-in-user-code".into()).font_family(kuvo_ui::theme::MONO_FONT).text_size(kuvo_ui::theme::scaled(px(24.))).medium().text_color(c.text).child(code))
                        .child(
                            Button::new("sign-in-copy-code", if self.copied { "Copied" } else { "Copy Code" }).icon(IconName::Copy).size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copying.clone()));
                                this.copied = true;
                                cx.notify();
                            })),
                        )
                        .into_any_element(),
                );
            }
            // Welcome already shows progress next to the account name for a device code.
            if !self.in_place || waits || attempt.user_code.is_none() {
                // How it's going, in its box's words (an agent being downloaded first), else waiting.
                let going = status.and_then(|status| status.message.clone()).filter(|message| !message.trim().is_empty()).unwrap_or_else(|| "Waiting for the page…".into());
                out.push(
                    div()
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::S2)
                        .child(div().debug_selector(|| "sign-in-waiting".into()).min_w_0().child(waiting_line(&going, cx)))
                        .when(waits, |row| {
                            row.child(Button::new("sign-in-paste-instead", "Paste the Address Instead").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.paste_instead(cx))))
                        })
                        .into_any_element(),
                );
            }
        }
        if self.in_place {
            out.extend(Self::reopen_page(attempt).map(|button| div().flex().child(button).into_any_element()));
            return out;
        }
        // (None yet: its agent is still getting ready.)
        if !is_page(&attempt.url) {
            return out;
        }
        let url = attempt.url.clone();
        out.push(
            div()
                .flex()
                .ml(px(-8.))
                .child(Button::new("sign-in-open", "Open the Page Again").ghost().size(ButtonSize::Small).icon_after(IconName::External).on_click(move |_, _, cx| kuvo_ui::links::open(&url, kuvo_ui::links::Place::SignIn, cx)))
                .into_any_element(),
        );
        out
    }

    pub(crate) fn reopen_page(attempt: &Attempt) -> Option<Button> {
        if !is_page(&attempt.url) {
            return None;
        }
        let url = attempt.url.clone();
        Some(Button::new("sign-in-open", "Reopen Page").size(ButtonSize::Small).away()
            .on_click(move |_, _, cx| kuvo_ui::links::open(&url, kuvo_ui::links::Place::SignIn, cx)))
    }
}

/// Under a list that's cut short.
pub(crate) fn found_by_typing(more: usize) -> String {
    format!("{more} more. Type to find {}.", if more == 1 { "it" } else { "them" })
}

fn words(text: &str, cx: &Context<SignIn>) -> AnyElement {
    div().text_ui(TypeSize::Body).text_color(cx.theme().colors.text).child(text.to_owned()).into_any_element()
}

fn quiet(text: &str, cx: &Context<SignIn>) -> AnyElement {
    div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(text.to_owned()).into_any_element()
}

fn working(text: &str, _cx: &Context<SignIn>) -> AnyElement {
    kuvo_ui::small::LoadingLabel::new("sign-in-loading", text.to_owned()).compact().into_any_element()
}

/// A quiet wait: a small spinner and the words, muted.
fn waiting_line(text: &str, cx: &Context<SignIn>) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .flex()
        .items_center()
        .gap(space::S2)
        .text_ui(TypeSize::Small)
        .text_color(c.text_muted)
        .child(kuvo_ui::small::spinner("sign-in-wait", IconSize::Nav, c.text_muted))
        .child(text.to_owned())
        .into_any_element()
}
