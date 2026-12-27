//! "Now with your own agents.": each plan someone pays for once, with what runs it; under them the
//! makers whose plans come with a key; at the foot the other ways in and the way on. A press signs
//! in right there, and whatever else is going on for a plan is said in its own tile.

use gpui::{
    AnyElement, App, Context, Div, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    canvas, div, px,
};
use kuvo_box::bots::{FreeModel, FreeState};
use kuvo_box::welcome::Says;
use kuvo_ui::{
    ActiveTheme as _, Button, ButtonSize, IconSize, PlanChip, PlanTile, StyledType as _, TypeSize,
    icon::Mark,
    menu::OwnTrigger,
    plan_tile::{self, fills},
    small::spinner,
    stage::{Place, Time, crosses, ease_in_out, ease_out, lerp, shows},
    theme::{mix, space},
    work_card::{self, MARK_AT},
};

use super::accounts::{Now, Row};
use super::example::{self, HANDS, Telling};
use super::key::{Card, OTHERS, maker_name};
use super::{Opening, Step, WAITS_FROM, puts, title, under_title};

pub(super) const TITLE: &str = "Now with your own agents.";
/// How long the example's three take to become the plans that ran them.
const MORPH: f32 = 0.75;
/// From the last plan to the makers, and from those to the foot.
const TO_KEYS: f32 = 26.;
const TO_FOOT: f32 = 34.;
const FOOT: f32 = 40.;
/// The foot where it stays in view while the rest scrolls under it.
const BAR: f32 = 70.;
/// Room for a tile's focus ring at the top of what scrolls.
const RING: f32 = 8.;
/// Room for the button beside his words.
const BESIDE: f32 = 130.;

/// A piece of work turning into the plan that did it, `p` of the way (or, from 1 to 0, back into
/// work): one frame, whose mark never leaves the window.
pub(crate) struct Turning {
    pub mark: Mark,
    pub card: Place,
    pub tile: Place,
    pub p: f32,
    /// How large the card is drawn.
    pub k: f32,
    /// What's in each, and how strong.
    pub in_card: Option<(AnyElement, f32)>,
    pub in_tile: Option<(AnyElement, f32)>,
}

impl Turning {
    pub fn draw(self, cx: &App) -> [AnyElement; 2] {
        let (c, p, k) = (&cx.theme().colors, self.p, self.k);
        let now = self.card.to(self.tile, p);
        let mark = [lerp(MARK_AT[0] * k, plan_tile::MARK_IN, p), lerp(MARK_AT[1] * k, self.tile.h / 2., p)];
        let size = lerp(work_card::MARK * k, plan_tile::MARK, p);
        let inside = |of: Place, (inner, ink): (AnyElement, f32)| div().absolute().left_0().top_0().w(px(of.w)).h(px(of.h)).opacity(ink).child(inner);
        let mut shadow = cx.theme().card_shadow();
        shadow.iter_mut().for_each(|shadow| shadow.color.a *= 1. - p);
        let frame = now
            .frame()
            .rounded(px(lerp(work_card::CORNER, plan_tile::CORNER, p)))
            .bg(mix(c.elevated, fills(c)[0], p))
            .shadow(shadow)
            .child(div().size_full().overflow_hidden().children(self.in_card.map(|inner| inside(self.card, inner))).children(self.in_tile.map(|inner| inside(self.tile, inner))));
        let mark = div().absolute().left(px(now.x + mark[0] - size / 2.)).top(px(now.y + mark[1] - size / 2.)).child(self.mark.size(px(size)));
        [frame.into_any_element(), mark.into_any_element()]
    }
}

/// What a plan's tile is called here, for the keyboard, the pointer and the tests.
pub(super) fn tile_name(key: &str) -> SharedString {
    format!("opening-plan-{key}").into()
}

impl Opening {
    /// What Chief says over the plans, and what the way on is.
    pub fn says(&self, cx: &App) -> Says {
        let said = self.sign_ins.read(cx).says(cx);
        match self.free.as_ref().filter(|_| !said.wants) {
            Some(FreeModel { state, words: Some(words), .. }) if *state != FreeState::Offered => {
                let enough = said.enough || matches!(state, FreeState::Coming | FreeState::Given);
                let go = match state {
                    FreeState::Given => "Start",
                    FreeState::Coming => "Go On",
                    _ => said.go,
                };
                Says { words: words.clone(), go, enough, wants: false }
            }
            _ => said,
        }
    }

    /// Whether he's talking about a free model: what can be done about it is beside his words then.
    fn says_free(&self, cx: &App) -> bool {
        !self.sign_ins.read(cx).says(cx).wants && self.free.as_ref().is_some_and(|free| matches!(free.state, FreeState::Failed | FreeState::Learns) && free.words.is_some())
    }

    /// Where the plan under the pointer is, or the one the keyboard is at.
    pub(super) fn lit_tile(&self, cx: &App) -> Option<Place> {
        let lit = self.at_keyboard.as_ref().or(self.hovered.as_ref())?;
        let at = self.sign_ins.read(cx).tiles(cx).iter().position(|row| tile_name(&row.key) == *lit)?;
        Some(self.lay.tile(at).moved(0., f32::from(self.scroll.offset().y)))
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
        self.tick(cx);
        self.tell_him(cx);
        cx.notify();
    }

    /// Which plan the keyboard is at, where that's what the person goes by. One with nothing left
    /// to press gives it back: from there Return is the way on.
    fn see_keyboard(&mut self, rows: &[Row], window: &mut Window, cx: &mut Context<Self>) {
        let at = rows.iter().find(|row| self.places.get(&tile_name(&row.key)).is_some_and(|place| place.is_focused(window)));
        if at.is_some_and(|row| !row.now.takes_press()) {
            window.focus(&self.focus_handle(cx), cx);
        }
        let at = at.filter(|row| row.now.takes_press() && window.last_input_was_keyboard()).map(|row| tile_name(&row.key));
        if self.at_keyboard != at {
            self.at_keyboard = at;
            self.tell_him(cx);
        }
    }

    pub(super) fn wall(&mut self, time: &Time, stay: f32, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (lay, still) = (self.lay, cx.reduce_motion());
        let rows = self.sign_ins.read(cx).tiles(cx);
        self.see_keyboard(&rows, window, cx);
        let said = self.says(cx);
        let mut all = Vec::new();
        all.extend(puts(still, (0., lay.title_y), lay.w, ease_out(time.ramp(0.2, 0.3)) * stay, title(TITLE, &lay, cx)));
        all.extend(self.his_words(time, stay, cx));

        // The example's three become the plans that ran them.
        let mut turning = Vec::new();
        let mut turned = Vec::new();
        if let Some((Step::Hello, left_at)) = self.before
            && left_at > HANDS + 0.8
            && !lay.small
            && !still
            && self.t() < MORPH
        {
            let told = Time::at(left_at + self.t());
            let works = example::works(&Telling { lay: &lay, time: &told, still, stay: 1. }, cx);
            for (card, (account, place, inner)) in works.into_iter().enumerate() {
                let Some(ix) = rows.iter().position(|row| row.agent && row.id == account) else { continue };
                let p = ease_in_out(time.ramp(0.04 * card as f32, MORPH - 0.15));
                let words = self.tile(&rows[ix], cx).words(cx).into_any_element();
                let old = 1. - time.ramp(0., 0.2);
                turned.push(ix);
                turning.push(Turning {
                    mark: rows[ix].mark(),
                    card: place,
                    tile: lay.tile(ix),
                    p,
                    k: lay.k,
                    in_card: (old > 0.).then_some((inner, old)),
                    in_tile: Some((words, time.ramp(MORPH - 0.35, 0.3))),
                });
            }
            time.moves(0., MORPH);
        }

        let tiles: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .filter_map(|(ix, row)| {
                let p = ease_out(time.ramp(0.35 + 0.03 * ix as f32, 0.3)) * stay;
                if p <= 0.001 || turned.contains(&ix) || self.into_card(&row.key) {
                    return None;
                }
                let (name, trigger) = (tile_name(&row.key), OwnTrigger::new());
                let card = self.card_beside(&name, &trigger, window, cx);
                let sees = self.keeps_in_view(&name, window, cx);
                let tile = trigger.around(self.tile(row, cx)).size_full();
                Some(lay.tile(ix).moved(0., RING - lay.wall_y).frame().opacity(p).child(tile).children(sees).children(card).into_any_element())
            })
            .collect();
        let tiles_h = lay.tiles_h(rows.len());
        // (Two lines of them have their room before they're known: the foot stays where it is.)
        let keys_h = self.keys_h.get().max(100. * lay.text);
        let foot_y = lay.wall_y + tiles_h + TO_KEYS + keys_h + TO_FOOT;
        self.bar = lay.small || foot_y + FOOT > lay.h - 60.;
        let keys = ease_out(time.ramp(0.65, 0.35)) * stay;
        let makers = (keys > 0.001).then(|| self.makers(window, cx)).flatten().map(|makers| {
            let (kept, view) = (self.keys_h.clone(), cx.entity_id());
            let measures = canvas(
                move |at, window, _| {
                    let h = f32::from(at.size.height);
                    if (kept.replace(h) - h).abs() > 0.5 {
                        window.on_next_frame(move |_, cx| cx.notify(view));
                    }
                },
                |_, _, _, _| {},
            );
            div().relative().mt(px(TO_KEYS)).mx_auto().w(px(lay.wall_w())).opacity(keys).child(makers).child(measures.absolute().size_full())
        });
        let shown = if self.bar { lay.h - BAR } else { lay.h };
        all.push(
            div()
                .id("opening-plans")
                .debug_selector(|| "opening-plans".into())
                .absolute()
                .left_0()
                .top(px(lay.wall_y - RING))
                .w(px(lay.w))
                .h(px(shown - lay.wall_y + RING))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().relative().w_full().h(px(tiles_h + RING)).children(tiles))
                .children(makers)
                .child(div().h(px(space::S4.into())).flex_none())
                .into_any_element(),
        );
        all.extend(turning.into_iter().flat_map(|turning| turning.draw(cx)));

        if self.bar {
            let c = &cx.theme().colors;
            all.extend(shows(0., lay.h - BAR, lay.w, stay * time.ramp(0.35, 0.3), div().h(px(BAR)).bg(c.surface).border_t_1().border_color(c.border)));
        }
        let y = if self.bar { lay.h - BAR + 14. } else { foot_y };
        let foot = self.foot(&said, time, cx);
        all.extend(shows(lay.mid() - lay.wall_w() / 2., y, lay.wall_w(), keys, foot));
        all
    }

    /// His sentence, the one before it gone before it comes, and what can be done about it.
    fn his_words(&self, time: &Time, stay: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lay = self.lay;
        let w = lay.line_w();
        // (On its way out, it's another step's that he says by now.)
        let said = if self.step == Step::Screen { &self.said_before } else { &self.said };
        let turns = self.since(time, said.since).ramp(0., 0.36);
        let beside = self.beside_his_words(cx);
        let room = if beside.is_some() { w - BESIDE * lay.text } else { w };
        let now = under_title(said.now.clone(), room, &lay, cx);
        let words = if turns < 1. { crosses(turns, true, under_title(said.before.clone(), room, &lay, cx), now) } else { now };
        let row = match beside {
            // (In the same line, the two together in the middle.)
            Some(button) => div().w_full().flex().justify_center().items_center().gap(space::S1).child(div().min_w_0().child(words)).child(div().flex_none().child(button)),
            None => div().w_full().child(words),
        };
        puts(cx.reduce_motion(), (lay.mid() - w / 2., lay.line_y), w, ease_out(time.ramp(0.35, 0.3)) * stay, div().debug_selector(|| "opening-says".into()).child(row))
    }

    /// What can be done about what he says: the box's own way on where the accounts couldn't be
    /// read, a sign-in's page again, or a free model after all.
    fn beside_his_words(&self, cx: &mut Context<Self>) -> Option<Button> {
        let sign_ins = self.sign_ins.read(cx);
        if let Some(label) = sign_ins.trouble_action(cx) {
            return Some(Button::new("opening-trouble", label).ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                this.sign_ins.update(cx, |sign_ins, cx| sign_ins.take_trouble_action(cx));
            })));
        }
        if let Some(page) = sign_ins.reopen_page(cx) {
            return Some(page.ghost());
        }
        if !self.says_free(cx) {
            return None;
        }
        let (label, act) = crate::chief::free_button(self.free.as_ref()?)?;
        let crate::chief::Act::FreeModel { learns } = act else { return None };
        Some(Button::new("opening-free", label).ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.want_free_model(learns, cx))))
    }

    /// One plan as it stands, a press on it doing what can be done about it.
    pub(super) fn tile(&mut self, row: &Row, cx: &mut Context<Self>) -> PlanTile {
        let name = tile_name(&row.key);
        let focus = self.place_of(&name, cx);
        let hovered = name.clone();
        let tile = PlanTile::new(name.clone(), row.mark(), row.name.clone(), row.under())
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
            Now::In => tile.ready("Signed in"),
            Now::Coming { cancels } | Now::Browser { cancels, .. } => tile.busy(cancels.then(|| stop(cx))),
            Now::Asks { .. } if self.card.as_ref().is_some_and(|card| card.is_of(&key)) => tile.busy(Some(stop(cx))),
            // (What it asks for was put away.)
            Now::Asks { .. } => tile.does("Continue", cx.listener(move |this, _, _, cx| this.open_card(Card::account(&key), cx))),
            Now::Stopped { .. } => tile.stopped(true).does("Try Again", cx.listener(move |this, _, _, cx| this.sign_in(&key, cx))),
        }
    }

    /// Sign In, Add Key or Try Again on a plan.
    pub(super) fn sign_in(&mut self, key: &str, cx: &mut Context<Self>) {
        self.tick(cx);
        self.sign_ins.update(cx, |sign_ins, cx| sign_ins.act(key, cx));
        cx.notify();
    }

    /// The makers whose plans come with a key, those of the others that are in use, and what opens
    /// the list of them all. None while nobody knows who's there.
    fn makers(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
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
            let chip = PlanChip::new(name.clone(), maker.name.clone()).mark(super::accounts::mark(false, &maker.id)).ready(ready);
            chips.push(self.chip(name, chip, cx.listener(move |this, _, window, cx| this.open_maker(&id, window.last_input_was_keyboard(), cx)), window, cx));
        }
        for (key, id, words) in &keyed.others {
            if !sign_ins.read(cx).in_use(key) {
                continue;
            }
            let (name, ready) = (tile_name(key), sign_ins.read(cx).is_in(key));
            let of = key.clone();
            let chip = PlanChip::new(name.clone(), words.clone()).mark(super::accounts::mark(false, id)).ready(ready);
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

    /// The other ways in, and the way on.
    fn foot(&mut self, said: &Says, time: &Time, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().colors.text_muted;
        let aside = |asks: &'static str, button: Button| {
            div().flex().flex_none().items_center().gap(px(3.)).text_ui(TypeSize::Small).text_color(muted).child(asks).child(button.ghost().size(ButtonSize::Small))
        };
        let mut ways = div().flex_1().min_w_0().flex().items_center().gap(px(22.));
        if self.can_join == Some(true) && !self.over_app {
            ways = ways.child(aside("Kuvo on another computer?", Button::new("opening-join", "Join It").accessible_name("Kuvo on another computer? Join It").on_click(cx.listener(|this, _, _, cx| this.join(cx)))));
        }
        let free = self.free.clone().filter(|_| self.sign_ins.read(cx).known());
        match free {
            Some(free) if free.state == FreeState::Coming => {
                ways = ways.child(
                    div().min_w_0().flex().items_center().gap(px(9.)).text_ui(TypeSize::Small).text_color(muted)
                        .child(spinner("opening-free-turns", IconSize::Nav, muted))
                        .child(div().min_w_0().truncate().child(free.now.unwrap_or_default()))
                        .child(div().flex_none().child(Button::new("opening-free-stop", "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.drop_free_model(cx))))),
                );
            }
            Some(free) if !matches!(free.state, FreeState::None | FreeState::Given) && !self.says_free(cx) => {
                ways = ways.child(aside("No plan?", Button::new("opening-free", "Use a Free Model").accessible_name("No plan? Use a Free Model").on_click(cx.listener(|this, _, _, cx| this.want_free_model(false, cx)))));
            }
            _ => {}
        }
        let waits = self.starting.is_some_and(|since| self.since(time, since).past(WAITS_FROM)) && !self.shows_app();
        let go = Button::new("opening-go", if self.over_app { "Done" } else { said.go }).size(ButtonSize::Large).loading(waits).on_click(cx.listener(|this, _, _, cx| this.start(cx)));
        let go = if said.enough { go.primary().shortcut("↵") } else { go.ghost() };
        div().w_full().h(px(FOOT)).flex().items_center().gap(space::S4).child(ways).child(div().flex_none().child(go))
    }

    /// The arrow keys go round the plans that can be pressed, from the first where the keyboard is at
    /// none.
    pub(super) fn walk(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let rows = self.sign_ins.read(cx).tiles(cx);
        let places: Vec<FocusHandle> = rows.iter().map(|row| self.place_of(&tile_name(&row.key), cx)).collect();
        let presses = |ix: &usize| rows[*ix].now.takes_press();
        let across = self.lay.across();
        let to = match places.iter().position(|place| place.is_focused(window)) {
            None if self.focus_handle(cx).is_focused(window) => (0..rows.len()).find(presses),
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

    /// Scrolls to the thing called `name` where the keyboard is at it and it's out of sight.
    fn keeps_in_view(&mut self, name: &SharedString, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.bar || !window.last_input_was_keyboard() || !self.place_of(name, cx).is_focused(window) {
            return None;
        }
        let (scroll, view) = (self.scroll.clone(), cx.entity_id());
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

    // MARK: A free model

    pub(super) fn want_free_model(&mut self, learns: bool, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        crate::live::run(self, self.live, cx, move || client.want_free_model(learns), |this, asked, cx| {
            // (How it goes from here its box says by itself. Refused, or never heard, it says nothing.)
            if let Err(why) = asked {
                let why = kuvo_box::accounts::said(&why);
                this.set_free(Some(FreeModel { state: FreeState::Failed, words: Some(why), now: None, label: Some("Try Again".into()) }), cx);
            }
        });
    }

    fn drop_free_model(&mut self, cx: &mut Context<Self>) {
        // (Another plan here may wait for the same install.)
        let keep = self.sign_ins.read(cx).waits_for_opencode();
        self.ask_box(cx, move |client| {
            client.drop_free_model(keep).ok();
        });
    }
}
