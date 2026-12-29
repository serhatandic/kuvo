//! New Bot: a new bot is a new chat. Its face (pressed, its colors and shapes; shuffled beside it),
//! its name if you want to give it one, and the message box, whose first message opens its chat.
//! Only a picked suggestion supplies a starting job. Suggestions sit under
//! the box until something's written.
//! What it offers is its computer's to say (`kuvo/bots/templates`, the models), and the bot is made
//! on the computer picked under the box.

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_box::bots::{NewBot, Template, Templates};
use kuvo_box::models::RunsOnComputer;
use kuvo_ui::{
    ActiveTheme, IconName, Raised as _, TextField, TextFieldEvent, Tone,
    button::{Button, ButtonSize},
    menu::{PopoverMenu, PopoverMenuHandle, Tooltip},
    theme::{radius, space},
};

use super::page::profile_face;
use crate::bot_face::{LookPart, is_made_of};
use crate::areas::Reading;
use crate::composer::{Composer, ComposerEvent, First, Target};
use crate::entries::COLUMN;

const FACE: Pixels = px(84.);
/// A long name scrolls in this much.
const NAME_WIDTH: Pixels = px(480.);
/// Under the message box, whatever's there (suggestions, what went wrong, nothing): so the box
/// never moves.
const UNDER: Pixels = px(88.);
/// Suggestions go two in a row where the box is narrower than this, else three.
const NARROW: Pixels = px(600.);
/// The most of an edited suggestion its box takes as a starting job, in characters.
const LONGEST_JOB: usize = 8_000;

/// A bot was made here, with what it's to be told first.
#[derive(Clone, Debug, PartialEq)]
pub struct BotMade {
    pub bot: String,
    pub session: String,
    /// The computer it was made on, by its key (none: this window's).
    pub computer: Option<String>,
    pub first: First,
}

pub struct NewBotPage {
    live: bool,
    name: Entity<TextField>,
    composer: Entity<Composer>,
    templates: Reading<Templates>,
    offered_on: Option<String>,
    /// The looks your other bots have, once they're known.
    taken: Option<Vec<(String, String)>>,
    look: Option<Look>,
    shuffles: u64,
    /// The suggestion it started from.
    template: Option<String>,
    /// That suggestion as it was when it filled this in: made only from the same one.
    picked: Option<Template>,
    /// The name and words it filled in again once it changed.
    filled: Option<(String, String)>,
    /// This one's own id: made again after a lost answer, it's still one bot.
    request: String,
    making: bool,
    error: Option<String>,
    looks: PopoverMenuHandle,
    width: Rc<Cell<Pixels>>,
    wants_focus: Option<FocusHandle>,
    #[cfg(feature = "stand-in")]
    held: Option<async_channel::Receiver<()>>,
    reading: Option<gpui::Task<()>>,
    making_it: Option<gpui::Task<()>>,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<BotMade> for NewBotPage {}

impl NewBotPage {
    pub(super) fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextField::new(cx).within("New Bot").bare().title().centered().placeholder("Name (optional)"));
        let composer = cx.new(|cx| Composer::new(client, Target::NewBot, live, cx));
        let field = composer.read(cx).field().clone();
        let subscriptions = [
            cx.subscribe(&name, |this: &mut Self, _, event: &TextFieldEvent, cx| match event {
                // (With nothing to do yet, on to what it should do.)
                TextFieldEvent::Submit(_) if this.is_blank(cx) => this.focus_composer(cx),
                TextFieldEvent::Submit(_) => this.composer.update(cx, |composer, cx| composer.send(cx)),
                TextFieldEvent::Changed => this.typed(cx),
                TextFieldEvent::Cancel => {}
            }),
            cx.subscribe(&field, |this: &mut Self, _, event: &TextFieldEvent, cx| {
                if *event == TextFieldEvent::Changed {
                    this.words_changed(cx);
                }
            }),
            cx.subscribe(&composer, |this: &mut Self, _, event: &ComposerEvent, cx| match event {
                ComposerEvent::Submitted => this.make(cx),
                ComposerEvent::RunsOn(_) => this.read(cx),
                _ => {}
            }),
            cx.observe(&composer, |_, _, cx| cx.notify()),
        ];
        Self {
            live,
            name,
            composer,
            templates: Reading::NotYet,
            offered_on: None,
            taken: None,
            look: None,
            shuffles: 0,
            template: None,
            picked: None,
            filled: None,
            request: super::new_request(),
            making: false,
            error: None,
            looks: PopoverMenuHandle::default(),
            width: Rc::new(Cell::new(px(COLUMN))),
            wants_focus: None,
            #[cfg(feature = "stand-in")]
            held: None,
            reading: None,
            making_it: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn name(&self) -> &Entity<TextField> {
        &self.name
    }

    pub fn composer(&self) -> &Entity<Composer> {
        &self.composer
    }

    /// What's wrong, as it's said under its box.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The look it shows and is made with. None until its computer says which there are.
    pub fn look(&self) -> Option<&Look> {
        self.look.as_ref()
    }

    /// The computer it's made on, by its key (none: this window's).
    pub(super) fn runs_on<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.composer.read(cx).runs_on()
    }

    /// Made on this one of your computers, where it can be.
    pub(crate) fn pick_computer(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.pick_computer(key, cx));
    }

    pub(super) fn set_runs_on(&mut self, computers: Vec<RunsOnComputer>, now: f64, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.set_runs_on(computers, now, cx));
    }

    /// The looks your other bots have, as the list says them.
    pub(super) fn set_taken(&mut self, taken: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.taken = Some(taken);
        self.first_look(cx);
    }

    /// It's on screen: what it offers is read again, and the keyboard goes to the message box.
    pub(super) fn show(&mut self, cx: &mut Context<Self>) {
        self.read(cx);
        self.focus_composer(cx);
    }

    fn focus_composer(&mut self, cx: &mut Context<Self>) {
        self.wants_focus = Some(self.composer.focus_handle(cx));
        cx.notify();
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| {
            if composer.reads() {
                composer.read_models(cx);
            } else {
                #[cfg(feature = "stand-in")]
                composer.read_at_once(cx);
            }
        });
        let client = self.composer.read(cx).client().clone();
        let on = self.runs_on(cx).map(str::to_owned);
        // (What another computer suggested isn't this one's to suggest.)
        if self.offered_on != on || self.offered().is_none() {
            self.templates = Reading::NotYet;
        }
        self.offered_on.clone_from(&on);
        self.reading = self.run(move || client.bot_templates(), move |this, read, cx| this.took(read, on.as_deref(), cx), cx);
        cx.notify();
    }

    /// Runs `work` on its computer: in the app off the window's thread, in tests and shots at once,
    /// unless it's held.
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Option<gpui::Task<()>> {
        #[cfg(feature = "stand-in")]
        if let Some(wait) = self.held.take() {
            return Some(cx.spawn(async move |this, cx| {
                let done = work();
                let _ = wait.recv().await;
                this.update(cx, |this, cx| then(this, done, cx)).ok();
            }));
        }
        crate::live::run(self, self.live, cx, work, then).into_task()
    }

    fn took(&mut self, read: kuvo_box::Result<Templates>, on: Option<&str>, cx: &mut Context<Self>) {
        if self.runs_on(cx) != on {
            return;
        }
        self.templates = crate::areas::reading(read, &self.templates);
        // (One this computer doesn't suggest: what it filled in stays, as yours.)
        if let Reading::Ready(templates) = &self.templates
            && self.template.as_ref().is_some_and(|id| !templates.templates.iter().any(|each| each.id == *id))
        {
            self.template = None;
        }
        self.follow_suggestion(cx);
        self.first_look(cx);
        cx.notify();
    }

    fn offered(&self) -> Option<&Templates> {
        match &self.templates {
            Reading::Ready(templates) => Some(templates),
            _ => None,
        }
    }

    fn picked_template(&self) -> Option<&Template> {
        let id = self.template.as_ref()?;
        self.offered()?.templates.iter().find(|each| each.id == *id)
    }

    // MARK: Its look

    /// The face it opens with: no other bot's, once both the looks and the bots are known.
    fn first_look(&mut self, cx: &mut Context<Self>) {
        if self.look.is_none() && self.taken.is_some() {
            self.shuffle(cx);
        }
    }

    /// Another color and shape, at once.
    pub fn shuffle(&mut self, cx: &mut Context<Self>) {
        let Some(looks) = self.offered().map(|templates| templates.looks.clone()) else { return };
        self.shuffles += 1;
        let seed = self.request.bytes().fold(self.shuffles.wrapping_mul(7_919), |seed, byte| seed.wrapping_mul(31).wrapping_add(byte.into()));
        let now = self.look.as_ref().map(|look| (look.color.as_str(), look.shape.as_str()));
        let Some((color, shape)) = kuvo_box::bots::another_look(&looks.colors, &looks.shapes, self.taken.as_deref().unwrap_or_default(), now, seed) else { return };
        let Some(face) = usize::try_from(seed % looks.faces.len().max(1) as u64).ok().and_then(|at| looks.faces.get(at)) else { return };
        // (What it's made of stays: only its color and shape are another.)
        let material = self.look.take().and_then(|look| look.material);
        self.look = Some(Look { color, shape, face: face.clone(), material });
        cx.notify();
    }

    pub fn pick_look(&mut self, part: LookPart<'_>, cx: &mut Context<Self>) {
        if let Some(look) = self.look.as_mut().filter(|_| !self.making) {
            part.put(look);
            cx.notify();
        }
    }

    /// The color or the shape `by` further on in its list, around its ends.
    fn step_look(&mut self, colors: bool, by: isize, cx: &mut Context<Self>) {
        let (Some(looks), Some(look)) = (self.offered().map(|templates| &templates.looks), &self.look) else { return };
        let (all, now) = if colors { (&looks.colors, &look.color) } else { (&looks.shapes, &look.shape) };
        let at = all.iter().position(|each| each == now).unwrap_or_default() as isize;
        let Some(next) = all.get((at + by).rem_euclid(all.len().max(1) as isize) as usize).cloned() else { return };
        if colors { self.pick_look(LookPart::Color(&next), cx) } else { self.pick_look(LookPart::Shape(&next), cx) }
    }

    // MARK: What it's told

    fn is_blank(&self, cx: &App) -> bool {
        let composer = self.composer.read(cx);
        composer.text(cx).trim().is_empty() && composer.attached().is_empty()
    }

    fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if self.error != error {
            self.error = error;
            cx.notify();
        }
    }

    /// Something was typed: what was wrong isn't said any more. (Not for what a changed suggestion
    /// filled in by itself: that's what it's about.)
    fn typed(&mut self, cx: &mut Context<Self>) {
        let filled = self.filled.as_ref().is_some_and(|(name, words)| self.name.read(cx).text() == name && self.composer.read(cx).text(cx) == *words);
        if !filled {
            self.filled = None;
            self.set_error(None, cx);
        }
    }

    /// Emptied, it's no suggestion's any more: the suggestions are back, and its name goes unless
    /// it's yours.
    fn words_changed(&mut self, cx: &mut Context<Self>) {
        self.typed(cx);
        if self.making || self.template.is_none() || !self.composer.read(cx).text(cx).trim().is_empty() {
            return;
        }
        let named = self.picked_template().map(|template| template.name.clone());
        self.template = None;
        if named.is_some_and(|named| self.name.read(cx).text() == named) {
            self.name.update(cx, |field, cx| field.set_text("", cx));
        }
        cx.notify();
    }

    /// A suggestion fills in its name, its look and its words, each yours to change before Return.
    pub fn pick_template(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(picked) = self.offered().and_then(|templates| templates.templates.iter().find(|each| each.id == id)).cloned() else { return };
        self.name.update(cx, |field, cx| field.set_text(picked.name.clone(), cx));
        self.composer.read(cx).field().clone().update(cx, |field, cx| field.set_text(picked.instructions.trim().to_owned(), cx));
        if picked.look.is_some() {
            self.look.clone_from(&picked.look);
        }
        self.picked = Some(picked.clone());
        self.template = Some(picked.id);
        self.set_error(None, cx);
        self.focus_composer(cx);
    }

    /// The suggestion it started from changed. Untouched, it's filled in again as it is now; with
    /// words of yours it's no suggestion's any more. Either way that's said in place of any other
    /// problem, so the next press is for what's here now.
    fn follow_suggestion(&mut self, cx: &mut Context<Self>) {
        let (Some(now), Some(was)) = (self.picked_template().cloned(), self.picked.clone()) else { return };
        if now.digest == was.digest || self.making {
            return;
        }
        let what = if self.composer.read(cx).text(cx).trim() != was.instructions.trim() {
            self.template = None;
            "Your words stay, and the bot is made from them alone."
        } else {
            let name = self.name.read(cx).text().to_owned();
            self.pick_template(&now.id, cx);
            if name != was.name {
                self.name.update(cx, |field, cx| field.set_text(name, cx));
            }
            self.filled = Some((self.name.read(cx).text().to_owned(), self.composer.read(cx).text(cx).to_owned()));
            if (&now.name, now.instructions.trim()) == (&was.name, was.instructions.trim()) {
                "See what it comes with in Marketplace first."
            } else {
                "Its new words are filled in: read them first."
            }
        };
        self.set_error(Some(format!("“{}” changed since you picked it. {what}", was.name)), cx);
    }

    /// Makes the bot from what's written, which stays until it's made.
    fn make(&mut self, cx: &mut Context<Self>) {
        if self.making {
            return;
        }
        let composer = self.composer.read(cx);
        let mut first = composer.first_message(cx);
        let home = composer.home_delivery();
        let (client, computer, model) = (composer.client().clone(), composer.runs_on().map(str::to_owned), composer.model());
        let place = composer.runs_on_name(computer.as_deref());
        let template = self.picked_template();
        let new = NewBot {
            name: self.name.read(cx).text().trim().to_owned(),
            look: self.look.clone(),
            personality: template.map(|template| template.personality.clone()),
            // (As the box under it says: the one it starts on too.)
            model,
            // (A bot gets a folder of its own: where it works is changed later, not here.)
            project: None,
            template: self.template.clone(),
            digest: self.picked.as_ref().filter(|picked| self.template.as_ref() == Some(&picked.id)).and_then(|picked| picked.digest.clone()),
            first_words: template.is_none().then(|| kuvo_protocol::new_bot::name_from(&first.draft.text)),
            job: template.map(|template| {
                let details: String = first.draft.text.trim().chars().take(LONGEST_JOB).collect();
                let line = (template.instructions.trim() == details).then(|| template.job.clone());
                (line, details)
            }),
            request: self.request.clone(),
        };
        self.making = true;
        self.error = None;
        self.composer.update(cx, |composer, cx| composer.set_making(true, cx));
        self.name.update(cx, |field, cx| field.set_disabled(true, cx));
        let pasted = crate::pasted::folder(cx);
        let work = move || {
            // (Its files first: one that can't go makes nothing.)
            first.read_files(&home, &client, &pasted)?;
            let made = client.make_bot(&new).map_err(|error| not_made(&error, &place))?;
            Ok::<_, String>((made.bot, first))
        };
        let then = move |this: &mut Self, made: Result<(kuvo_box::areas::Bot, First), String>, cx: &mut Context<Self>| {
            this.making = false;
            this.composer.update(cx, |composer, cx| composer.set_making(false, cx));
            this.name.update(cx, |field, cx| field.set_disabled(false, cx));
            match made {
                Ok((bot, first)) => {
                    this.start_again(cx);
                    cx.emit(BotMade { bot: bot.id, session: bot.session, computer, first });
                }
                Err(why) => {
                    this.set_error(Some(why), cx);
                    this.focus_composer(cx);
                    // (It may be the suggestion that changed.)
                    if this.template.is_some() {
                        this.read(cx);
                    }
                }
            }
            cx.notify();
        };
        self.making_it = self.run(work, then, cx);
        cx.notify();
    }

    /// Made: the next one starts blank, with an id and a face of its own.
    fn start_again(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.clear_sent(cx));
        self.name.update(cx, |field, cx| field.set_text("", cx));
        self.template = None;
        self.request = super::new_request();
        // (The one just made has this one, before the list says so.)
        if let (Some(look), Some(taken)) = (self.look.take(), &mut self.taken) {
            taken.push((look.color, look.shape));
        }
        self.first_look(cx);
    }

    /// What it asks its computer next (what it offers, or the bot) is answered once it's let go.
    #[cfg(feature = "stand-in")]
    pub fn hold_next(&mut self) -> async_channel::Sender<()> {
        let (release, wait) = async_channel::bounded(1);
        self.held = Some(wait);
        release
    }

    /// Its colors and shapes, open (for shots, which press nothing).
    pub fn open_looks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.look.is_some() && !self.making {
            let looks = LookCard::new(&cx.entity(), cx);
            self.looks.open(looks, window, cx);
        }
    }

    // MARK: Drawn

    fn face(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(look) = self.look.clone() else {
            return div().debug_selector(|| "new-face-blank".into()).child(kuvo_ui::AvatarFrame::blank(FACE)).into_any_element();
        };
        let drawn = profile_face("new-bot", &look, FACE);
        // (Pressed, the keyboard stays where it was: back in the message box as its card closes.)
        let face = div().id("new-face").debug_selector(|| "new-face".into()).rounded(radius::CARD).on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default()).child(drawn);
        let shown = if self.making {
            face.into_any_element()
        } else {
            let face = face
                .role(gpui::Role::Button)
                .aria_label("Colour and shape")
                .cursor_pointer()
                .tab_index(0)
                .border_1()
                .m(px(-1.))
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.border_color(c.accent))
                .tooltip(|_, cx| Tooltip::new("Colour and shape").build(cx))
                // (A press is the popover's own; this is Return and Space.)
                .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                    if event.is_keyboard() {
                        this.open_looks(window, cx);
                    }
                }));
            let page = cx.entity();
            PopoverMenu::view("new-looks", face, move |_, cx| page.update(cx, |_, cx| LookCard::new(&cx.entity(), cx))).with_handle(self.looks.clone()).align_center().into_any_element()
        };
        let shuffle = Button::icon_only("new-shuffle", IconName::Shuffle, "Shuffle").quiet().size(ButtonSize::Small).disabled(self.making).on_click(cx.listener(|this, _, _, cx| this.shuffle(cx)));
        div()
            .relative()
            .child(shown)
            .child(div().absolute().left_full().top_0().bottom_0().pl(space::S4).flex().items_center().child(shuffle))
            .into_any_element()
    }

    /// What's under the message box: what went wrong, else what it could be while nothing's written.
    fn under(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(error) = &self.error {
            return Some(kuvo_ui::Notice::said("new-error", Tone::Error, error.clone()).into_any_element());
        }
        if let Some(note) = self.composer.read(cx).note() {
            return Some(kuvo_ui::Notice::said("new-note", if note.warning { Tone::Warning } else { Tone::Info }, note.text.clone()).into_any_element());
        }
        if self.making || !self.is_blank(cx) {
            return None;
        }
        match &self.templates {
            Reading::NotYet => None,
            Reading::Failed(why) => Some(kuvo_ui::CouldntLoad::new("new-failed", why.clone()).line().on_retry(cx.listener(|this, _, _, cx| this.read(cx))).into_any_element()),
            Reading::Ready(templates) if templates.templates.is_empty() => None,
            Reading::Ready(templates) => {
                let fit = if self.width.get() < NARROW { 2 } else { 3 };
                let shown: Vec<_> = templates.templates.iter().take(fit).map(|template| self.suggestion(template, cx)).collect();
                // (Fewer than fit keep the width.)
                let room = (shown.len()..fit).map(|_| div().flex_1().min_w_0());
                Some(div().debug_selector(|| "new-suggestions".into()).w_full().flex().gap(space::S3).children(shown).children(room).into_any_element())
            }
        }
    }

    fn suggestion(&self, template: &Template, cx: &mut Context<Self>) -> AnyElement {
        let id = template.id.clone();
        let mut card = kuvo_ui::OptionCard::new(format!("new-suggestion-{id}"), template.name.clone())
            .mark(kuvo_ui::OptionMark::None)
            .compact()
            .one_line()
            .description(template.job.clone());
        if let Some(look) = template.look.as_ref().or(self.look.as_ref()) {
            card = card.leading(profile_face(&format!("new-suggestion-{id}"), look, px(32.)));
        }
        div().flex_1().min_w_0().child(card.on_click(cx.listener(move |this, _, _, cx| this.pick_template(&id, cx)))).into_any_element()
    }
}

/// Why a bot wasn't made, in its computer's words where it said, else that it stopped answering.
fn not_made(error: &kuvo_box::Error, computer: &str) -> String {
    match error {
        kuvo_box::Error::NotRunning(_) | kuvo_box::Error::Unreachable(_) => format!("{computer} stopped answering, so the bot wasn’t made. Your words are still here."),
        error => kuvo_box::accounts::said(error),
    }
}

impl Focusable for NewBotPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl Render for NewBotPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.wants_focus.take() {
            window.focus(&focus, cx);
        }
        let (measured, page) = (self.width.clone(), cx.entity().downgrade());
        let measure = gpui::canvas(
            move |bounds, _, cx| {
                if measured.replace(bounds.size.width) != bounds.size.width {
                    // (Drawn again once this one's done: said while it draws, it would be missed.)
                    let page = page.clone();
                    cx.defer(move |cx| drop(page.update(cx, |_, cx| cx.notify())));
                }
            },
            |_, _, _, _| {},
        );
        div().id("new-bot-scroll").size_full().bg(cx.theme().colors.surface).overflow_y_scroll().child(
            div().w_full().min_h_full().flex().flex_col().items_center().justify_center().px(space::S6).py(space::S6).child(
                div()
                    .relative()
                    .w_full()
                    .max_w(px(COLUMN))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(measure.absolute().top_0().left_0().size_full())
                    .child(self.face(cx))
                    .child(div().id("new-name").debug_selector(|| "new-name".into()).role(gpui::Role::TextInput).aria_label("Name (optional)").w_full().max_w(NAME_WIDTH).pt(space::S3).pb(space::S5).child(self.name.clone()))
                    .child(self.composer.clone())
                    // (Before what it could be: that's only for while nothing's missing.)
                    .children(self.composer.update(cx, |composer, cx| composer.sign_in_bar(cx)).filter(|_| !self.making).map(|bar| div().w_full().pt(space::S6).child(bar)))
                    .child(div().debug_selector(|| "new-under".into()).w_full().min_h(UNDER).pt(space::S6).children(self.under(cx))),
            ),
        )
    }
}

/// Its colors, its shapes (in that color) and its materials (on that shape), in a card under its
/// face, which changes as they're picked. ← and → go through the colors, ↑ and ↓ the shapes.
struct LookCard {
    page: Entity<NewBotPage>,
    focus: FocusHandle,
    _page: Subscription,
}

impl EventEmitter<DismissEvent> for LookCard {}

impl Focusable for LookCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl LookCard {
    fn new(page: &Entity<NewBotPage>, cx: &mut App) -> Entity<Self> {
        let page = page.clone();
        cx.new(|cx| Self { focus: cx.focus_handle(), _page: cx.observe(&page, |_, _, cx| cx.notify()), page })
    }

    fn pick(&self, part: LookPart<'_>, cx: &mut Context<Self>) {
        self.page.update(cx, |page, cx| page.pick_look(part, cx));
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let (colors, by) = match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                return cx.emit(DismissEvent);
            }
            "left" => (true, -1),
            "right" => (true, 1),
            "up" => (false, -1),
            "down" => (false, 1),
            _ => return,
        };
        cx.stop_propagation();
        self.page.update(cx, |page, cx| page.step_look(colors, by, cx));
    }
}

impl Render for LookCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let page = self.page.read(cx);
        let card = div()
            .id("new-looks-card")
            .debug_selector(|| "new-looks-card".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .occlude()
            .popover_shell(cx)
            .p(space::S4)
            .flex()
            .flex_col()
            .items_center()
            .gap(space::S2);
        let (Some(looks), Some(look)) = (page.offered().map(|templates| templates.looks.clone()), page.look.clone()) else { return card };
        // One to pick: named under the pointer and to VoiceOver, which says whether it's on.
        let choice = |id: String, named: String, on: bool| {
            let (selector, tip) = (id.clone(), named.clone());
            div()
                .id(SharedString::from(id))
                .debug_selector(move || selector)
                .role(gpui::Role::RadioButton)
                .aria_label(named)
                .aria_toggled(on.into())
                .flex()
                .items_center()
                .justify_center()
                .tab_index(0)
                .cursor_pointer()
                .tooltip(move |_, cx| Tooltip::new(tip.clone()).build(cx))
        };
        let colors: Vec<_> = looks.colors.iter().map(|color| {
            let (on, picked) = (*color == look.color, color.clone());
            choice(format!("new-color-{color}"), crate::queue::marks::color_name(color), on)
                .size(px(26.))
                .rounded(radius::PILL)
                .border_2()
                .border_color(if on { c.text } else { gpui::transparent_black() })
                .focus_visible(|s| s.border_color(c.accent))
                .on_click(cx.listener(move |this, _, _, cx| this.pick(LookPart::Color(&picked), cx)))
                .child(kuvo_ui::bot::swatch(kuvo_ui::bot::Shape::of(&look.shape), color, &c.art.bot, px(18.)))
                .into_any_element()
        }).collect();
        let face = |id: String, named: &str, on: bool, look: Look| {
            choice(format!("new-{id}"), super::capitalized(named), on)
                .size(px(36.))
                .rounded(radius::NAV)
                .border_1()
                .border_color(if on { c.accent } else { gpui::transparent_black() })
                .when(!on, |d| d.hover(|s| s.bg(c.hover)))
                .focus_visible(|s| s.border_color(c.accent))
                .child(profile_face(&format!("new-face-{id}"), &look, px(22.)))
        };
        let shapes: Vec<_> = looks.shapes.iter().map(|shape| {
            let picked = shape.clone();
            face(format!("shape-{shape}"), shape, *shape == look.shape, Look { shape: shape.clone(), ..look.clone() })
                .on_click(cx.listener(move |this, _, _, cx| this.pick(LookPart::Shape(&picked), cx)))
        }).collect();
        let materials: Vec<_> = looks.materials.iter().map(|material| {
            let picked = material.clone();
            face(format!("material-{material}"), material, is_made_of(&look, material), Look { material: Some(material.clone()), ..look.clone() })
                .on_click(cx.listener(move |this, _, _, cx| this.pick(LookPart::Material(&picked), cx)))
        }).collect();
        let row = || div().flex().flex_none().items_center().justify_center().gap(space::S1_5);
        card.child(kuvo_ui::bot::swatch_rows(colors, space::S1_5)).child(row().children(shapes)).when(!materials.is_empty(), |card| card.child(row().children(materials)))
    }
}
