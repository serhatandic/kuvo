//! Add a Computer: a short code this computer makes (`POST kuvo/computers/add/code`), for a computer
//! with a screen (typed in Kuvo there) and for a server (asked for by its installer), then who asks
//! to join, and how that goes. The code renews itself while the page is open: the one before it is
//! still listened for until it ends, so one being typed goes on working.

use std::time::Duration;

use gpui::{AnyElement, Context, Div, FontWeight, HighlightStyle, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, StyledText, Task, div, px};
use kuvo_box::accounts::said;
use kuvo_box::areas::{SetupCode, SetupPairing};
use kuvo_ui::{
    ActiveTheme, Card, Icon, IconName, IconSize, ListRow, StyledType, TypeSize,
    button::{Button, ButtonSize},
    code_block::{CodeBlock, CopyButton},
    small::spinner,
    theme::space,
};

use super::{ComputersEvent, ComputersView, PAGE_WIDTH, Shown};
use crate::areas::Reading;

/// The one-line install command for a server with no app. Its installer asks for the code (read from
/// its prompt, never passed as an argument), so the code is never part of this command.
pub(super) const INSTALL_COMMAND: &str = "curl -fsSL https://kuvo.run/install.sh | sh -s -- --server";
/// Where a computer with a screen gets Kuvo.
const GET_KUVO: &str = "https://www.kuvo.run/code/";

/// How often it's asked whether somebody used the code.
const ASKED_EVERY: Duration = Duration::from_secs(2);
/// A new code is made this long before the shown one ends (ms).
const RENEWED_BEFORE: f64 = 120_000.;
/// How long until something that failed is tried again by itself (ms).
const AGAIN_AFTER: f64 = 10_000.;
/// Open this long, the page renews its code only while the app is in front (ms).
const RENEWED_UNSEEN: f64 = 3_600_000.;
/// Joining takes about a minute: after this long it's said to be late (ms).
const LATE_AFTER: f64 = 180_000.;

/// Add a Computer's code and who used it. Kept while another page shows.
pub(super) struct Code {
    stage: Stage,
    /// The code shown; `Failed` has this computer's words.
    made: Reading<SetupCode>,
    /// The one shown before it, until it ends.
    before: Option<SetupCode>,
    /// How often in a row the relay wasn't reached.
    unreached: u32,
    /// Before then no code is asked for again (ms).
    not_before: f64,
    /// Since when the page is open (ms).
    opened: f64,
    /// Which ask the answer belongs to (an earlier ask's answer is dropped).
    asked: u64,
    /// The ask under way, and the page's clock (the live app's tasks).
    asking: Option<Task<()>>,
    clock: Option<Task<()>>,
}

enum Stage {
    /// The code waits to be used.
    Code,
    Request(Request),
    /// Allowed at `since`, and on its way into the list as `key`.
    Joining { name: String, key: String, since: f64 },
    NotAdded { name: String, why: String },
}

/// Somebody used the code, and waits to be allowed.
#[derive(Clone)]
struct Request {
    ticket: String,
    ends: f64,
    id: String,
    name: String,
    system: String,
    source: String,
    number: String,
    deciding: bool,
    /// Why the choice couldn't be sent.
    problem: Option<String>,
}

const CODE_ENDED: &str = "That code no longer works.";

impl Code {
    pub(super) fn new() -> Code {
        Code { stage: Stage::Code, made: Reading::NotYet, before: None, unreached: 0, not_before: 0., opened: 0., asked: 0, asking: None, clock: None }
    }

    /// Over again, with a new code.
    fn reset(&mut self) {
        *self = Code { asked: self.asked + 1, opened: self.opened, clock: self.clock.take(), ..Code::new() };
    }

    /// The code shown, while it works.
    fn live(&self, now: f64) -> Option<&SetupCode> {
        match &self.made {
            Reading::Ready(made) if made.expires > now => Some(made),
            _ => None,
        }
    }

    /// The code of `ticket` can't be used any more: another is made.
    fn ended(&mut self, ticket: &str) {
        if self.before.as_ref().is_some_and(|before| before.ticket.as_deref() == Some(ticket)) {
            self.before = None;
        } else if matches!(&self.made, Reading::Ready(made) if made.ticket.as_deref() == Some(ticket)) {
            self.made = Reading::NotYet;
        }
    }

    fn end(&mut self, name: String, why: String) {
        self.reset();
        self.stage = Stage::NotAdded { name, why };
    }
}

/// How the page stands, as it's drawn.
enum Drawn {
    /// This computer adds none, with its reason.
    Cannot(String),
    Making,
    Code(String),
    Offline,
    /// No code could be made, and why.
    Failed { title: String, why: String },
    Request(Request),
    Joining { name: String },
    Late { name: String, line: String },
    NotAdded { name: String, why: String },
}

impl ComputersView {
    fn now_ms(&self) -> f64 {
        if self.live {
            crate::time::now_ms()
        } else {
            self.now.unwrap_or_else(crate::time::now_ms)
        }
    }

    /// Add a Computer opened: what's under way goes on; what ended is over, and a new code is made.
    pub(super) fn open_setup_code(&mut self, cx: &mut Context<Self>) {
        self.setup_code.opened = self.now_ms();
        if matches!(self.setup_code.stage, Stage::NotAdded { .. }) || matches!(self.setup_code.made, Reading::Failed(_)) {
            self.setup_code.reset();
        }
        if self.live {
            self.setup_code.clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(ASKED_EVERY).await;
                    if this.update(cx, |this, cx| this.setup_code_step(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        self.setup_code_step(cx);
    }

    /// Add a Computer left: nothing is asked until it's opened again.
    pub(super) fn close_setup_code(&mut self) {
        self.setup_code.clock = None;
    }

    /// Over with a new code: New Code, Start Again, Try Again.
    fn new_setup_code(&mut self, cx: &mut Context<Self>) {
        self.setup_code.reset();
        self.setup_code_step(cx);
    }

    /// The one next thing for the page: a code made or renewed, or whether somebody used it.
    pub(super) fn setup_code_step(&mut self, cx: &mut Context<Self>) {
        self.note_setup_code_joined(cx);
        cx.notify();
        let now = self.now_ms();
        // (While this computer joins others itself, or that isn't known yet, it adds none.)
        let joins = self.join.as_ref().is_none_or(|join| !join.read(cx).known() || join.read(cx).shown());
        if self.shown != Shown::Add || joins || self.setup_code.asking.is_some() || !matches!(&self.adding, Reading::Ready(adding) if adding.can) {
            return;
        }
        match &self.setup_code.stage {
            Stage::Request(request) if request.ends <= now && !request.deciding => {
                let name = request.name.clone();
                return self.setup_code.end(name, CODE_ENDED.into());
            }
            Stage::Request(request) if !request.deciding => {
                let (ticket, id) = (request.ticket.clone(), request.id.clone());
                return self.ask_setup(
                    move |client| client.setup_pairing(&ticket, "poll", Some(&id)),
                    |this, answer, _| {
                        if matches!(answer, Ok(SetupPairing::Denied))
                            || matches!(answer, Err(ref error) if error.status() == Some(409))
                        {
                            this.setup_code.reset();
                        }
                    },
                    cx,
                );
            }
            Stage::Code => {}
            _ => return,
        }
        self.setup_code.before.take_if(|before| before.expires <= now);
        let wanted = match &self.setup_code.made {
            Reading::NotYet => true,
            Reading::Failed(_) => return,
            Reading::Ready(made) if made.ticket.is_none() => return,
            Reading::Ready(made) => {
                let seen = !self.live || now - self.setup_code.opened < RENEWED_UNSEEN || cx.active_window().is_some();
                made.expires - now <= RENEWED_BEFORE && seen
            }
        };
        if wanted && now >= self.setup_code.not_before {
            self.make_setup_code(cx);
        } else {
            self.ask_who_joins(cx);
        }
    }

    /// Asks this computer something about the code, off this thread in the app.
    fn ask_setup<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&kuvo_box::BoxClient) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.setup_code.asked += 1;
        let asked = self.setup_code.asked;
        let client = self.client.clone();
        if !self.live {
            let done = work(&client);
            return then(self, done, cx);
        }
        self.setup_code.asking = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| {
                if this.setup_code.asked != asked {
                    return;
                }
                this.setup_code.asking = None;
                then(this, done, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn make_setup_code(&mut self, cx: &mut Context<Self>) {
        self.ask_setup(
            |client| client.add_setup_code(),
            |this, done, _| {
                let now = this.now_ms();
                let code = &mut this.setup_code;
                match done {
                    Ok(made) => {
                        code.unreached = 0;
                        // (Never one after another, whatever becomes of them.)
                        code.not_before = now + AGAIN_AFTER;
                        if let Reading::Ready(before) = std::mem::replace(&mut code.made, Reading::Ready(made)) {
                            code.before = Some(before).filter(|before| before.expires > now);
                        }
                    }
                    Err(error) if error.status() == Some(503) => {
                        // (Once is often a hiccup: tried again at once, before it's said.)
                        code.not_before = if code.unreached == 0 { now } else { now + AGAIN_AFTER };
                        code.unreached += 1;
                    }
                    // (The one shown still works: another try later.)
                    Err(_) if code.live(now).is_some() => code.not_before = now + AGAIN_AFTER,
                    Err(error) => code.made = Reading::Failed(said(&error)),
                }
            },
            cx,
        );
    }

    /// Whether somebody used the code shown, or the one before it.
    fn ask_who_joins(&mut self, cx: &mut Context<Self>) {
        let now = self.now_ms();
        let shown = self.setup_code.live(now).cloned();
        let codes: Vec<(String, f64)> = shown.into_iter().chain(self.setup_code.before.clone()).filter_map(|code| code.ticket.map(|ticket| (ticket, code.expires))).collect();
        if codes.is_empty() {
            return;
        }
        self.ask_setup(
            move |client| codes.into_iter().map(|(ticket, ends)| (client.setup_pairing(&ticket, "poll", None), ticket, ends)).collect::<Vec<_>>(),
            |this, answers, cx| {
                let now = this.now_ms();
                let mut unreached = false;
                for (answer, ticket, ends) in answers {
                    match answer {
                        Ok(SetupPairing::Waiting) => {}
                        Ok(SetupPairing::Request { request, name, system, source, number }) => {
                            this.setup_code.stage = Stage::Request(Request { ticket, ends, id: request, name, system, source, number, deciding: false, problem: None });
                            break;
                        }
                        // (Decided in another window of the app.)
                        Ok(SetupPairing::Approved { name, key }) => {
                            this.setup_code.reset();
                            this.setup_code.stage = Stage::Joining { name, key, since: now };
                            this.note_setup_code_joined(cx);
                            break;
                        }
                        Err(error) if error.status() == Some(503) => unreached = true,
                        // (Ended: denied in another window, or not known here any more.)
                        Ok(SetupPairing::Denied) => this.setup_code.ended(&ticket),
                        Err(error) if error.status().is_some_and(|status| (400..500).contains(&status)) => this.setup_code.ended(&ticket),
                        Err(_) => {}
                    }
                }
                this.setup_code.unreached = if unreached { this.setup_code.unreached + 1 } else { 0 };
            },
            cx,
        );
    }

    /// Allow or Don't Allow for who asks to join.
    pub fn decide_setup(&mut self, allow: bool, cx: &mut Context<Self>) {
        let Stage::Request(request) = &mut self.setup_code.stage else { return };
        if request.deciding {
            return;
        }
        (request.deciding, request.problem) = (true, None);
        let (ticket, id, name) = (request.ticket.clone(), request.id.clone(), request.name.clone());
        self.ask_setup(
            move |client| client.setup_pairing(&ticket, if allow { "approve" } else { "deny" }, Some(&id)),
            move |this, done, cx| match done {
                Ok(SetupPairing::Approved { name, key }) => {
                    let since = this.now_ms();
                    this.setup_code.reset();
                    this.setup_code.stage = Stage::Joining { name, key, since };
                    this.note_setup_code_joined(cx);
                }
                Ok(_) => this.setup_code.end(name, CODE_ENDED.into()),
                // (Nothing was decided: the choice stays.)
                Err(error) if error.status() == Some(503) => {
                    if let Stage::Request(request) = &mut this.setup_code.stage {
                        (request.deciding, request.problem) = (false, Some(said(&error)));
                    }
                }
                Err(error) => this.setup_code.end(name, said(&error)),
            },
            cx,
        );
        cx.notify();
    }

    /// The computer that was allowed is in the list: its page says what it still needs. Only the
    /// exact key counts; other changes to the list are never taken for it.
    pub(super) fn note_setup_code_joined(&mut self, cx: &mut Context<Self>) {
        let (Reading::Ready(computers), Stage::Joining { key, .. }) = (&self.computers, &self.setup_code.stage) else { return };
        if !computers.iter().any(|computer| !computer.here && &computer.key == key) {
            return;
        }
        let place = format!("computer:{key}");
        self.setup_code.reset();
        if self.shown == Shown::Add {
            cx.emit(ComputersEvent::Select(Some(place)));
        }
    }

    fn setup_code_drawn(&self) -> Drawn {
        let this = &self.this_box;
        match &self.adding {
            Reading::NotYet => return Drawn::Making,
            Reading::Failed(why) => return Drawn::Failed { title: format!("{this} couldn’t be asked"), why: why.clone() },
            Reading::Ready(adding) if !adding.can => return Drawn::Cannot(adding.why.clone().unwrap_or_default()),
            Reading::Ready(_) => {}
        }
        let (code, now) = (&self.setup_code, self.now_ms());
        match &code.stage {
            Stage::Code => {}
            Stage::Request(request) => return Drawn::Request(request.clone()),
            Stage::Joining { name, since, .. } if now - since < LATE_AFTER => return Drawn::Joining { name: name.clone() },
            Stage::Joining { name, since, .. } => {
                let line = format!("You allowed it at {}. Look at its screen: Kuvo there says what it waits for.", crate::time::clock(*since));
                return Drawn::Late { name: name.clone(), line };
            }
            Stage::NotAdded { name, why } => return Drawn::NotAdded { name: name.clone(), why: why.clone() },
        }
        let no_code = || format!("{this} couldn’t make a code");
        match (&code.made, code.live(now)) {
            (Reading::Failed(why), _) => Drawn::Failed { title: no_code(), why: why.clone() },
            (Reading::Ready(made), _) if made.ticket.is_none() => {
                Drawn::Failed { title: no_code(), why: made.problem.clone().unwrap_or_else(|| "Update Kuvo there, then try again.".into()) }
            }
            // (A code can't be used while its computer is offline.)
            (_, Some(_)) if code.unreached >= 3 => Drawn::Offline,
            (_, Some(made)) => Drawn::Code(made.code.clone()),
            _ if code.unreached >= 2 => Drawn::Offline,
            _ => Drawn::Making,
        }
    }

    /// What the page says now: its title there and the line under it (tests).
    pub fn add_words(&self) -> (String, String) {
        match self.setup_code_drawn() {
            Drawn::Cannot(why) => (format!("Computers aren’t added from {}", self.this_box), why),
            Drawn::Making => ("Making a code…".into(), String::new()),
            Drawn::Code(code) => (code, String::new()),
            Drawn::Offline => (format!("{} seems to be offline", self.this_box), "A code appears here once it’s back.".into()),
            Drawn::Failed { title, why } => (title, why),
            Drawn::Request(request) => (format!("{} wants to join", request.name), format!("{}, from {}. Allow it only if its screen shows this number:", request.system, request.source)),
            Drawn::Joining { name } => (format!("{name} is joining…"), "This takes about a minute. You can leave this page.".into()),
            Drawn::Late { name, line } => (format!("{name} hasn’t joined yet"), line),
            Drawn::NotAdded { name, why } => (format!("{name} wasn’t added"), why),
        }
    }

    /// Add a Computer: the code for either kind of computer, or how the one joining gets on; then
    /// what else there is to do about another computer.
    pub(super) fn add_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let drawn = self.setup_code_drawn();
        let (title, line) = self.add_words();
        // (Not while one is asking or joining. Kept while the code is made, so nothing moves as it comes.)
        let explains = !matches!(drawn, Drawn::Cannot(_) | Drawn::Request(_) | Drawn::Joining { .. } | Drawn::Late { .. });
        // One line with what it means and what to do about it: every state but the code and the ask.
        let row = |id: &'static str, icon: AnyElement, button: Option<Button>| {
            let mut row = ListRow::new(id, title.clone()).selector(id).wrap_title().in_card(true, true).start_slot(div().flex().items_center().justify_center().size(px(20.)).child(icon));
            if !line.is_empty() {
                row = row.description(line.clone());
            }
            if let Some(button) = button {
                row = row.end_slot(button.size(ButtonSize::Row));
            }
            row.into_any_element()
        };
        let icon = |name: IconName| Icon::new(name).size(IconSize::Nav).color(c.icon).into_any_element();
        let warns = || Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element();
        let spins = |id: &'static str| spinner(id, IconSize::Nav, c.text_muted).into_any_element();
        let again = |id: &'static str, label: &'static str| Button::new(id, label).outlined().on_click(cx.listener(|this, _, _, cx| this.new_setup_code(cx)));
        // (Asked of this computer again: what it couldn't say, or a new code.)
        let retry = || Button::new("add-again", "Try Again").outlined().on_click(cx.listener(|this, _, _, cx| {
            if this._adding_follow.is_none() || matches!(this.adding, Reading::Failed(_)) {
                this.read_adding(cx);
            }
            this.new_setup_code(cx);
        }));
        let body = match drawn {
            Drawn::Cannot(_) => row("add-cannot", icon(IconName::Info), None),
            Drawn::Making => row("add-making", spins("add-making-spin"), None),
            Drawn::Offline => row("add-offline", icon(IconName::Cloud), None),
            Drawn::Failed { .. } => row("add-failed", warns(), Some(retry())),
            Drawn::Joining { .. } => row("add-joining", spins("add-joining-spin"), None),
            Drawn::Late { .. } => row("add-late", warns(), Some(again("add-again", "Start Again"))),
            Drawn::NotAdded { .. } => row("add-not-added", icon(IconName::Close), Some(again("add-again", "New Code"))),
            Drawn::Code(code) => self.code_card(code, cx),
            Drawn::Request(request) => {
                let words = |words: String| div().text_ui(TypeSize::Body).text_color(c.text_muted).child(words);
                Card::new()
                    .selector("add-request")
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::S4)
                            .child(div().flex().flex_col().gap(space::S1).child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title.clone())).child(words(line.clone())))
                            .child(div().debug_selector(|| "add-number".into()).text_ui(TypeSize::Title).medium().tabular().text_color(c.text).child(request.number.clone()))
                            .children(request.problem.clone().map(|problem| div().debug_selector(|| "add-problem".into()).text_ui(TypeSize::Small).text_color(c.warning_text).child(problem)))
                            .child(
                                div()
                                    .flex()
                                    .gap(space::S2)
                                    .child(Button::new("add-deny", "Don’t Allow").outlined().disabled(request.deciding).on_click(cx.listener(|this, _, _, cx| this.decide_setup(false, cx))))
                                    .child(Button::new("add-allow", "Allow").primary().loading(request.deciding).on_click(cx.listener(|this, _, _, cx| this.decide_setup(true, cx)))),
                            ),
                    )
                    .into_any_element()
            }
        };
        // (Not over what's under way: someone asking to join, or joining.)
        let quiet = !matches!(self.setup_code.stage, Stage::Request(_) | Stage::Joining { .. });
        let cloud = quiet.then(|| self.cloud_card(cx)).flatten();
        let join = quiet.then(|| self.join_card(cx)).flatten();
        let head = div()
            .debug_selector(|| "add-title".into())
            .pt(space::S8)
            .pb(space::S6)
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("Add a Computer"))
            .children(explains.then(|| div().text_ui(TypeSize::Body).text_color(c.text_muted).child("Its sessions, bots and agents run there and show here.")));
        div()
            .id("add-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div().w_full().flex().justify_center().px(space::S8).pb(space::S10).child(
                    div().w_full().max_w(px(PAGE_WIDTH)).flex().flex_col().child(head).child(body).children(cloud.map(|card| div().pt(space::S3).child(card))).children(join.map(|card| div().pt(space::S6).child(card))),
                ),
            )
            .into_any_element()
    }

    /// The code, for a computer with a screen and for a server: beside each other where there's room.
    fn code_card(&self, code: String, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let way = |id: &'static str, title: &'static str, line: AnyElement| -> Div {
            div()
                .debug_selector(move || id.into())
                .flex_1()
                .min_w(px(260.))
                .flex()
                .flex_col()
                .gap(space::S3)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::S1)
                        .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
                        .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(line)),
                )
        };
        let choose = "On first launch, choose Join It. Otherwise, go to Settings › Add a Computer… › Join Your Computers… Then enter this code and choose Ask to Join.";
        let buttons = ["Join It", "Add a Computer…", "Join Your Computers…", "Ask to Join"].into_iter().filter_map(|label| {
            choose.find(label).map(|at| (at..at + label.len(), HighlightStyle { color: Some(c.text), font_weight: Some(FontWeight::MEDIUM), ..Default::default() }))
        });
        let screen = way("add-with-screen", "With a screen", StyledText::new(choose).with_highlights(buttons).into_any_element())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().debug_selector(|| "add-code".into()).text_mono(TypeSize::Title).text_color(c.text).child(code.clone()))
                    .child(CopyButton::new("add-code-copy", code)),
            )
            .child(div().flex().text_ui(TypeSize::Small).child(CopyButton::new("add-link", GET_KUVO).link("Copy the link to get Kuvo")));
        let server = way("add-server", "A server", "Run this there. It asks for the same code.".into_any_element()).child(
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(div().flex_1().min_w_0().child(CodeBlock::new("add-command", INSTALL_COMMAND).compact().wrap(true)))
                .child(CopyButton::new("add-command-copy", INSTALL_COMMAND)),
        );
        Card::new().selector("add-ways").child(div().flex().flex_wrap().gap(space::S8).child(screen).child(server)).into_any_element()
    }

    /// The third way, under the two free ones: a computer rented from Kuvo, while they're sold.
    fn cloud_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let from = self.account.as_ref().map(|account| account.read(cx)).filter(|account| account.supported && account.on_sale()).map(|account| account.from_price())?;
        let c = cx.theme().colors.clone();
        let half = || div().flex_1().min_w(px(260.)).flex().flex_col();
        let offer = half()
            .gap(space::S3)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child("In the cloud"))
                    .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child("No second computer? Rent one from Kuvo.")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(Button::new("add-rent-go", "See Plans").outlined().size(ButtonSize::Row).on_click(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::Select(Some("plans".into()))))))
                    .children(from.map(|from| div().debug_selector(|| "add-rent-from".into()).text_ui(TypeSize::Body).text_color(c.text).child(format!("From {from}")))),
            );
        let facts = ["Ready in minutes, with nothing to set up", "Keeps working when this computer is off", "Always on, so bots keep their schedule"].map(|words| {
            div()
                .flex()
                .items_start()
                .gap(space::S2)
                .text_ui(TypeSize::Body)
                .text_color(c.text_muted)
                .child(div().h(TypeSize::Body.line_height()).flex().items_center().child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.success)))
                .child(div().flex_1().min_w_0().child(words))
        });
        Some(Card::new().selector("add-rent").child(div().flex().flex_wrap().gap(space::S8).child(offer).child(half().gap(space::S1).children(facts))).into_any_element())
    }

    /// Others this computer could join instead. Its button goes under the words where there's no room beside them.
    fn join_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let join = self.join.as_ref().filter(|join| join.read(cx).offered()).cloned()?;
        let c = cx.theme().colors.clone();
        let words = div()
            .debug_selector(|| "add-join-words".into())
            .flex_1()
            .min_w(px(220.))
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child("Already use Kuvo on another computer?"))
            .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(format!("Join {} to it with a code from there.", self.this_box)));
        let button = Button::new("add-join-go", "Join Your Computers…").outlined().size(ButtonSize::Row).on_click(move |_, _, cx| join.update(cx, |join, cx| join.begin(cx)));
        Some(Card::new().selector("add-join").child(div().flex().flex_wrap().items_center().gap(space::S3).child(words).child(button)).into_any_element())
    }
}
