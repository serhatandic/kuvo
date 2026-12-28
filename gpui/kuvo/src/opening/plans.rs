//! "Now with your own agents.": each plan someone pays for once, with what runs it; under them the
//! makers whose plans come with a key; at the foot the other ways in and the way on. A press signs
//! in right there, and whatever else is going on for a plan is said in its own tile.

use gpui::{
    AnyElement, App, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
    canvas, div, px,
};
use kuvo_box::bots::{FreeModel, FreeState};
use kuvo_box::welcome::Says;
use kuvo_ui::{
    ActiveTheme as _, Button, ButtonSize, IconSize, StyledType as _, TypeSize,
    icon::Mark,
    plan_tile::{self, fills},
    small::spinner,
    stage::{Place, Time, crosses, ease_in_out, ease_out, lerp, shows},
    theme::{mix, space},
    work_card::{self, MARK_AT},
};

use crate::plan_list::sign_ins::Now;
use crate::plan_list::{RING, tile_name};

use super::example::{self, HANDS, Telling};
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

impl Opening {
    /// What Chief says over the plans, and what the way on is.
    pub fn says(&self, cx: &App) -> Says {
        let sign_ins = self.sign_ins.read(cx);
        let mut said = sign_ins.says(cx);
        // (Its own words while there's nothing else to say.)
        if let Some(words) = &self.told.words
            && !said.wants && sign_ins.settled() && sign_ins.on_its_way(cx).is_none() && sign_ins.ready() == self.first_ready
        {
            said.words = words.to_string();
        }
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
        let lit = self.list.read(cx).lit()?;
        let at = self.sign_ins.read(cx).tiles(cx).iter().position(|row| tile_name(&row.key) == *lit)?;
        Some(self.lay.tile(at).moved(0., f32::from(self.scroll.offset().y)))
    }

    pub(super) fn wall(&mut self, time: &Time, stay: f32, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (lay, still) = (self.lay, cx.reduce_motion());
        let rows = self.sign_ins.read(cx).tiles(cx);
        if self.list.update(cx, |list, cx| list.see_keyboard(&rows, window, cx)) {
            self.tell_him(cx);
        }
        let said = self.says(cx);
        let mut all = Vec::new();
        all.extend(puts(still, (0., lay.title_y), lay.w, ease_out(time.ramp(0.2, 0.3)) * stay, title(self.title(), &lay, cx)));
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
                let words = self.list.update(cx, |list, cx| list.words_of(&rows[ix], cx));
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
                let plan = self.list.update(cx, |list, cx| list.plan(row, window, cx));
                Some(lay.tile(ix).moved(0., RING - lay.wall_y).frame().opacity(p).children(plan).into_any_element())
            })
            .collect();
        let tiles_h = lay.tiles_h(rows.len());
        // (Two lines of them have their room before they're known: the foot stays where it is.)
        let keys_h = self.keys_h.get().max(100. * lay.text);
        let foot_y = lay.wall_y + tiles_h + TO_KEYS + keys_h + TO_FOOT;
        self.bar = lay.small || foot_y + FOOT > lay.h - 60.;
        let scrolls = self.bar.then(|| self.scroll.clone());
        self.list.update(cx, |list, _| list.scrolls_in(scrolls));
        let keys = ease_out(time.ramp(0.65, 0.35)) * stay;
        let makers = (keys > 0.001).then(|| self.list.update(cx, |list, cx| list.makers(window, cx))).flatten().map(|makers| {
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

    /// What the way on is called. (Over the app nothing is done yet while something waits for an
    /// account, and closing them before it's being signed in to calls that off.)
    pub fn way_on(&self, said: &Says, cx: &App) -> &'static str {
        match &self.told.needs {
            Some(key) => match self.sign_ins.read(cx).now_of(key, cx) {
                Now::Unknown | Now::Out { .. } | Now::Stopped { .. } => "Cancel",
                Now::In | Now::Coming { .. } | Now::Browser { .. } | Now::Asks { .. } => "Close",
            },
            None if self.over_app => "Done",
            None => said.go,
        }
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
        let needs = self.told.needs.is_some();
        let go = Button::new("opening-go", self.way_on(said, cx)).size(ButtonSize::Large).loading(waits).on_click(cx.listener(|this, _, _, cx| this.start(cx)));
        let go = if said.enough && !needs { go.primary().shortcut("↵") } else { go.ghost() };
        div().w_full().h(px(FOOT)).flex().items_center().gap(space::S4).child(ways).child(div().flex_none().child(go))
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
