//! The list of plans to sign in with, wherever it stands: each plan someone pays for once, the
//! makers whose plans come with a key, and every other provider. A press signs in right there,
//! whatever goes on for a plan is said in its own tile, and what a sign-in asks for opens in a
//! small card beside it. Whoever holds it lays its pieces out.

pub mod account_row;
pub mod bar;
mod card;
pub mod computer_plans;
pub mod sign_ins;

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement as _, ParentElement as _,
    ScrollHandle, SharedString, Styled as _, Subscription, Window, canvas, div, px,
};
use kuvo_ui::{ActiveTheme as _, Button, PlanChip, PlanTile, StyledType as _, TypeSize, menu::OwnTrigger, theme::space};

use card::{Card, OTHERS, maker_name};
use sign_ins::{CardPutAway, Now, Row, SignIns, mark};

/// Room for a tile's focus ring at the edge of what scrolls.
pub const RING: f32 = 8.;

/// The pointer came to a plan, or left it.
pub struct Pointed;

/// The plans of one of your computers, asked for somewhere in the app.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlansAsked {
    /// Which, by its key (none: the window's own).
    pub on: Option<String>,
    /// To add an account; else to sign in to a first one.
    pub adds: bool,
    /// The conversation there that goes on with the one signed in to.
    pub goes_on: Option<String>,
}

pub struct PlanList {
    sign_ins: Entity<SignIns>,
    /// Where the keyboard is while it's at none of its things.
    focus: FocusHandle,
    /// The tile the pointer is on, and the one the keyboard is at.
    hovered: Option<SharedString>,
    at_keyboard: Option<SharedString>,
    /// The keyboard's place at each thing, by its name here.
    places: HashMap<SharedString, FocusHandle>,
    /// What a sign-in asks for, beside its plan; and those whose question was shown.
    card: Option<Card>,
    asked: HashSet<String>,
    /// The sign-ins asked for here: only what they ask for opens here. None: whichever asks.
    begun: Option<HashSet<String>>,
    /// It's beside one account, with no tiles or chips.
    of_one: bool,
    /// A plan signed in to can have another account here.
    adds: bool,
    /// The conversation that goes on with what's signed in to here.
    goes_on: Option<String>,
    /// What it scrolls in, while it doesn't fit.
    scrolls: Option<ScrollHandle>,
    wants_focus: Option<FocusHandle>,
    _watch: Vec<Subscription>,
}

impl EventEmitter<Pointed> for PlanList {}

impl Focusable for PlanList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// What a plan's tile is called here, for the keyboard, the pointer and the tests.
pub fn tile_name(key: &str) -> SharedString {
    format!("opening-plan-{key}").into()
}

impl PlanList {
    pub fn new(sign_ins: Entity<SignIns>, cx: &mut Context<Self>) -> Self {
        let focus = sign_ins.read(cx).focus().clone();
        let put_away = cx.subscribe(&sign_ins, |this: &mut Self, _, away: &CardPutAway, cx| {
            if this.card.as_ref().is_some_and(|card| card.is_of(&away.0)) {
                this.put_away(true, cx);
            }
        });
        Self {
            sign_ins,
            focus,
            hovered: None,
            at_keyboard: None,
            places: HashMap::new(),
            card: None,
            asked: HashSet::new(),
            begun: None,
            of_one: false,
            adds: false,
            goes_on: None,
            scrolls: None,
            wants_focus: None,
            _watch: vec![put_away],
        }
    }

    /// The same somewhere else in the app, beside other places that sign in there: it has a
    /// keyboard's place of its own, and opens only what's asked of a sign-in begun in it.
    pub fn in_app(sign_ins: Entity<SignIns>, cx: &mut Context<Self>) -> Self {
        let follows = cx.observe(&sign_ins, |this: &mut Self, _, cx| {
            this.follow_cards(cx);
            cx.notify();
        });
        let mut list = Self::new(sign_ins, cx);
        list._watch.push(follows);
        (list.focus, list.begun) = (cx.focus_handle(), Some(HashSet::new()));
        list
    }

    /// The same beside one account alone: whatever that asks for opens there, a maker's plan too.
    pub fn of_one(sign_ins: Entity<SignIns>, cx: &mut Context<Self>) -> Self {
        Self { of_one: true, ..Self::in_app(sign_ins, cx) }
    }

    /// A plan signed in to can have another account from here on.
    pub fn adds_accounts(&mut self) {
        self.adds = true;
    }

    /// `conversation`, on this computer, goes on with what's signed in to here.
    pub fn goes_on(&mut self, conversation: Option<String>) {
        self.goes_on = conversation;
    }

    /// The keyboard starts at the plan `key`, the one it's opened for.
    pub fn starts_at(&mut self, key: &str, cx: &mut Context<Self>) {
        self.wants_focus = Some(self.place_of(&tile_name(key), cx));
    }

    pub fn sign_ins(&self) -> &Entity<SignIns> {
        &self.sign_ins
    }

    /// What takes the keyboard now, once: whoever draws the list gives it that.
    pub fn takes_focus(&mut self) -> Option<FocusHandle> {
        self.wants_focus.take()
    }

    /// Nothing in it is pointed at, by the pointer or the keyboard.
    pub fn leave(&mut self) {
        (self.hovered, self.at_keyboard, self.wants_focus) = (None, None, None);
    }

    /// The same, and its card is gone, whatever goes on for it.
    pub fn close(&mut self) {
        self.leave();
        self.card = None;
    }

    pub fn has_card(&self) -> bool {
        self.card.is_some()
    }

    /// It scrolls in `view` (none: all of it is in sight).
    pub fn scrolls_in(&mut self, view: Option<ScrollHandle>) {
        self.scrolls = view;
    }

    /// The keyboard's place at the thing called `name`, the same each time it's drawn.
    fn place_of(&mut self, name: &SharedString, cx: &mut Context<Self>) -> FocusHandle {
        self.places.entry(name.clone()).or_insert_with(|| cx.focus_handle()).clone()
    }

    /// The tile under the pointer, or the one the keyboard is at.
    pub fn lit(&self) -> Option<&SharedString> {
        self.at_keyboard.as_ref().or(self.hovered.as_ref())
    }

    /// The plan the keyboard is at, by its tile's name (tests).
    #[cfg(feature = "stand-in")]
    pub fn keyboard_at(&self) -> Option<&SharedString> {
        self.at_keyboard.as_ref()
    }

    /// The pointer came to a plan, or left it.
    fn point_at(&mut self, name: SharedString, on: bool, cx: &mut Context<Self>) {
        if on {
            self.hovered = Some(name);
        } else if self.hovered.as_ref() == Some(&name) {
            self.hovered = None;
        } else {
            return;
        }
        cx.emit(Pointed);
        cx.notify();
    }

    /// Which plan the keyboard is at, where that's what the person goes by. One with nothing left
    /// to press gives it back: from there Return is the way on.
    /// Whether that's another now.
    pub fn see_keyboard(&mut self, rows: &[Row], window: &mut Window, cx: &mut Context<Self>) -> bool {
        let at = rows.iter().find(|row| self.places.get(&tile_name(&row.key)).is_some_and(|place| place.is_focused(window)));
        if at.is_some_and(|row| !row.now.takes_press()) {
            window.focus(&self.focus, cx);
        }
        let at = at.filter(|row| row.now.takes_press() && window.last_input_was_keyboard()).map(|row| tile_name(&row.key));
        let moved = self.at_keyboard != at;
        self.at_keyboard = at;
        moved
    }

    /// One plan as it stands, a press on it doing what can be done about it.
    fn tile(&mut self, row: &Row, cx: &mut Context<Self>) -> PlanTile {
        let name = tile_name(&row.key);
        let focus = self.place_of(&name, cx);
        let hovered = name.clone();
        // (Whose it is counts where another can be added to it.)
        let under = Some(&row.now).filter(|now| self.adds && matches!(now, Now::In)).and_then(|_| self.sign_ins.read(cx).whose(&row.key)).unwrap_or_else(|| row.under());
        let tile = PlanTile::new(name.clone(), row.mark(), row.name.clone(), under)
            .lit(self.hovered.as_ref() == Some(&name))
            .track_focus(focus)
            .on_hover(cx.listener(move |this, on: &bool, _, cx| this.point_at(hovered.clone(), *on, cx)));
        let stop = |cx: &mut Context<Self>| {
            let key = row.key.clone();
            Button::new(SharedString::from(format!("{name}-cancel")), "Cancel").on_click(cx.listener(move |this, _, window, cx| {
                this.sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel(&key, cx));
                this.close_card_of(&key, window, cx);
            }))
        };
        let key = row.key.clone();
        match &row.now {
            Now::Unknown | Now::Out { does: None, .. } => tile,
            Now::Out { does: Some(does), .. } => tile.does(*does, cx.listener(move |this, _, _, cx| this.sign_in(&key, cx))),
            Now::In if self.adds && self.sign_ins.read(cx).takes_another(&key) => tile.does("Add Another", cx.listener(move |this, _, _, cx| this.sign_in(&key, cx))),
            Now::In => tile.ready("Signed in"),
            Now::Coming { cancels } | Now::Browser { cancels, .. } => tile.busy(cancels.then(|| stop(cx))),
            Now::Asks { .. } if self.card.as_ref().is_some_and(|card| card.is_of(&key)) => tile.busy(Some(stop(cx))),
            // (What it asks for was put away.)
            Now::Asks { .. } => tile.does("Continue", cx.listener(move |this, _, _, cx| this.open_card(Card::account(&key), cx))),
            Now::Stopped { .. } => tile.stopped(true).does("Try Again", cx.listener(move |this, _, _, cx| this.sign_in(&key, cx))),
        }
    }

    /// The words in a plan's tile, for whoever draws its frame.
    pub fn words_of(&mut self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        self.tile(row, cx).words(cx).into_any_element()
    }

    /// A plan's tile, as large as what it's put in, with the card open beside it.
    pub fn plan(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (name, trigger) = (tile_name(&row.key), OwnTrigger::new());
        let card = self.card_beside(&name, &trigger, window, cx);
        let sees = self.keeps_in_view(&name, window, cx);
        let tile = trigger.around(self.tile(row, cx)).size_full().into_any_element();
        [tile].into_iter().chain(sees).chain(card).collect()
    }

    /// Sign In, Add Key or Try Again on a plan.
    pub fn sign_in(&mut self, key: &str, cx: &mut Context<Self>) {
        self.begin(key);
        let (from, goes_on) = (self.focus.clone(), self.goes_on.clone());
        self.sign_ins.update(cx, |sign_ins, cx| {
            sign_ins.goes_on(key, goes_on);
            sign_ins.act_from(key, from, cx);
        });
        cx.notify();
    }

    /// The same, on that account itself also where it's said to be signed in to.
    fn sign_in_again(&mut self, key: &str, cx: &mut Context<Self>) {
        self.begin(key);
        let (from, goes_on) = (self.focus.clone(), self.goes_on.clone());
        self.sign_ins.update(cx, |sign_ins, cx| {
            sign_ins.goes_on(key, goes_on);
            sign_ins.sign_in_again(key, from, cx);
        });
        cx.notify();
    }

    /// What this sign-in asks for opens here from now on.
    fn begin(&mut self, key: &str) {
        if let Some(begun) = &mut self.begun {
            begun.insert(key.to_owned());
        }
    }

    /// The makers whose plans come with a key, those of the others that are in use, and what opens
    /// the list of them all. None while nobody knows who's there.
    pub fn makers(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sign_ins = self.sign_ins.clone();
        let (keyed, known) = { let sign_ins = sign_ins.read(cx); (sign_ins.keyed(), sign_ins.known()) };
        if !known || (keyed.makers.is_empty() && keyed.others.is_empty()) {
            return None;
        }
        let mut chips = Vec::new();
        for maker in &keyed.makers {
            let name = maker_name(&maker.id);
            let ready = maker.ways.iter().any(|way| sign_ins.read(cx).is_in(&way.key));
            let id = maker.id.clone();
            let chip = PlanChip::new(name.clone(), maker.name.clone()).mark(mark(false, &maker.id)).ready(ready);
            chips.push(self.chip(name, chip, cx.listener(move |this, _, window, cx| this.open_maker(&id, window.last_input_was_keyboard(), cx)), window, cx));
        }
        for (key, id, words) in &keyed.others {
            if !sign_ins.read(cx).in_use(key) {
                continue;
            }
            let (name, ready) = (tile_name(key), sign_ins.read(cx).is_in(key));
            let of = key.clone();
            let chip = PlanChip::new(name.clone(), words.clone()).mark(mark(false, id)).ready(ready);
            chips.push(self.chip(name, chip, cx.listener(move |this, _, window, cx| this.open_other(Some(of.clone()), window.last_input_was_keyboard(), cx)), window, cx));
        }
        if !keyed.others.is_empty() {
            let name: SharedString = "opening-others".into();
            chips.push(self.chip(name.clone(), PlanChip::new(name, OTHERS), cx.listener(|this, _, window, cx| this.open_other(None, window.last_input_was_keyboard(), cx)), window, cx));
        }
        let c = &cx.theme().colors;
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Or a plan that comes with a key"))
                .child(div().flex().flex_wrap().gap(space::S2).children(chips))
                .into_any_element(),
        )
    }

    fn chip(&mut self, name: SharedString, chip: PlanChip, press: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (focus, trigger) = (self.place_of(&name, cx), OwnTrigger::new());
        let card = self.card_beside(&name, &trigger, window, cx);
        let sees = self.keeps_in_view(&name, window, cx);
        trigger.around(chip.selected(card.is_some()).track_focus(focus).on_click(press)).children(sees).children(card).into_any_element()
    }

    /// The arrow keys go round the plans that can be pressed, from the first where the keyboard is at
    /// none. They stand `across` to a row.
    pub fn walk(&mut self, key: &str, across: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let rows = self.sign_ins.read(cx).tiles(cx);
        let places: Vec<FocusHandle> = rows.iter().map(|row| self.place_of(&tile_name(&row.key), cx)).collect();
        let presses = |ix: &usize| rows[*ix].now.takes_press();
        let to = match places.iter().position(|place| place.is_focused(window)) {
            None if self.focus.is_focused(window) => (0..rows.len()).find(presses),
            None => return false,
            Some(at) => match key {
                "left" => (0..at).rev().find(presses),
                "right" => (at + 1..rows.len()).find(presses),
                "up" => (0..at).rev().filter(|ix| (at - ix) % across == 0).find(presses),
                _ => (at + 1..rows.len()).filter(|ix| (ix - at) % across == 0).find(presses),
            },
        };
        if let Some(to) = to {
            window.focus(&places[to], cx);
            cx.notify();
        }
        true
    }

    /// `body` as the place it's held in somewhere in the app: the keyboard's while it's at none of
    /// its things. Escape puts its card away, the arrow keys go round plans `across` to a row.
    fn held(&mut self, body: Div, across: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(focus) = self.takes_focus() {
            window.focus(&focus, cx);
        }
        body.track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let taken = match key {
                    _ if event.keystroke.modifiers.modified() => false,
                    "escape" if this.has_card() => {
                        this.close_card(window, cx);
                        true
                    }
                    "left" | "right" | "up" | "down" if !this.has_card() => across.is_some_and(|across| this.walk(key, across, window, cx)),
                    _ => false,
                };
                if taken {
                    cx.stop_propagation();
                }
            }))
            .into_any_element()
    }

    /// Scrolls to the thing called `name` where the keyboard is at it and it's out of sight.
    fn keeps_in_view(&mut self, name: &SharedString, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let scroll = self.scrolls.clone()?;
        if !window.last_input_was_keyboard() || !self.place_of(name, cx).is_focused(window) {
            return None;
        }
        let view = cx.entity_id();
        Some(
            canvas(
                move |at, window, _| {
                    let shown = scroll.bounds();
                    let (over, under) = (shown.top() - at.top(), at.bottom() - shown.bottom());
                    let by = if over > px(-RING) { over + px(RING) } else if under > px(-RING) { -(under + px(RING)) } else { return };
                    let was = scroll.offset();
                    let to = (was.y + by).min(px(0.)).max(-scroll.max_offset().y);
                    if (to - was.y).abs() > px(0.5) {
                        scroll.set_offset(gpui::point(was.x, to));
                        window.on_next_frame(move |_, cx| cx.notify(view));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
            .into_any_element(),
        )
    }
}
