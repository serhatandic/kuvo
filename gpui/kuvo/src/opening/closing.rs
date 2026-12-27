//! The app closing around Chief. He goes to the middle of his chat with what he says, the plans go,
//! and those that do one of the first jobs become its card on the way; the sidebar comes in from its
//! side, and the title bar and the writing field show where they stay. What he asks there is his first
//! message ([`FirstJobs`]), drawn here until all of it stands: then his chat has it, in the same place.

use gpui::{AnyElement, AppContext as _, Context, Entity, IntoElement as _, ParentElement as _, SharedString, Styled as _, Window, div, px};
use kuvo_box::areas::Look;
use kuvo_ui::{
    ActiveTheme as _,
    stage::{Time, ease_in_out, lerp, ramp, shows},
};

use super::{AFTER_HIM, Asks, CHIEF, LONG, Opening, Step, lay::Jobs};
use crate::{
    bot_face,
    first_jobs::{FirstJobs, Told},
    title_bar,
};

/// How long the app takes to close, from a moment after it can.
const FROM: f32 = 0.05;
const CLOSES_IN: f32 = 0.85;
/// The plans are gone by then.
const PLANS_GO: f32 = 0.22;
/// The app's title bar and writing field show over this.
const SHOWS_IN: f32 = 0.3;
/// All of it stands from here on.
const OVER: f32 = 1.35;
/// How long all of it takes to go where it doesn't close into his first message, or to come over the
/// app.
const GOES_IN: f32 = 0.25;
/// The plans are all there by then.
const PLANS_THERE: f32 = 1.;
/// How long his chat may take to be laid out: something else may have come in its place.
const LAID_OUT_IN: f32 = 2.;

/// The app behind it, which it closes into.
pub(super) struct Closing {
    /// Chief, as the app has him.
    him: (SharedString, Look),
    /// Where his first message stands in his chat, once that's laid out; and since when it's waited
    /// for.
    at: Option<Jobs>,
    asked: f64,
    /// The plans that become its cards on the way.
    cards: Vec<SharedString>,
}

impl Opening {
    /// Looks for the first jobs, as soon as there's a box to ask, and again whenever who's signed in
    /// changes: that says who does each.
    pub(super) fn look_for_jobs(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|_| self.closing.is_none() && !self.over_app) else { return };
        let with = self.sign_ins.read(cx).signed_in();
        if self.looked_with.as_ref() == Some(&with) {
            return;
        }
        self.looked_with = Some(with);
        let live = self.live;
        let jobs = self.jobs.get_or_insert_with(|| cx.new(|cx| FirstJobs::new(client, live, cx))).clone();
        jobs.update(cx, |jobs, cx| jobs.look_for(cx));
    }

    /// What he asks first in the app, once it's being looked for.
    pub fn jobs(&self) -> Option<&Entity<FirstJobs>> {
        self.jobs.as_ref()
    }

    /// Whether the app can close around him from here: from the plans it's one movement.
    pub fn closes_around_him(&self) -> bool {
        self.step == Step::Plans
    }

    /// The app is there behind it, in the chat of the bot Chief is there, which has his first message:
    /// it closes into that, once it's laid out.
    pub fn close_into(&mut self, bot: &str, look: &Look, cx: &mut Context<Self>) {
        let Some(jobs) = self.jobs.clone().filter(|_| !self.shows_app()) else { return };
        self.tick(cx);
        jobs.update(cx, |jobs, cx| {
            jobs.set_chief(bot, look, cx);
            jobs.hold(true, cx);
        });
        self.closing = Some(Closing { him: (bot.to_owned().into(), look.clone()), at: None, asked: self.clock.now, cards: Vec::new() });
        cx.notify();
    }

    /// The app is there behind it, and it just goes.
    pub fn go_away(&mut self, cx: &mut Context<Self>) {
        self.tick(cx);
        if self.step != Step::Closing && self.gone.is_none() {
            self.gone = Some(self.clock.now);
            self.tell_those_who_came(false, cx);
            cx.notify();
        }
    }

    /// Whether the app is there behind it.
    pub fn shows_app(&self) -> bool {
        self.over_app || self.closing.is_some() || self.gone.is_some()
    }

    /// How far the app has closed around him: 1 once all of it is in its place.
    pub fn closed(&self) -> f32 {
        match self.step {
            Step::Closing => ease_in_out(ramp(self.t(), FROM, CLOSES_IN)),
            _ => f32::from(u8::from(self.over_app || self.closing.is_none() && self.gone.is_some())),
        }
    }

    /// Says once that the app has its place.
    pub(super) fn ends(&mut self, cx: &mut Context<Self>) {
        let over = match self.gone {
            Some(since) => self.passed(since) >= GOES_IN,
            None => self.step == Step::Closing && self.t() >= OVER,
        };
        if over && !std::mem::replace(&mut self.over, true) {
            cx.emit(Asks::Over);
        }
    }

    /// How much of its ground, and of what's on it, is there while it comes over the app or just
    /// goes. One goes after the other: its Chief and the app's never stand side by side.
    pub(super) fn stays(&self, time: &Time) -> (f32, f32) {
        let half = GOES_IN / 2.;
        if let Some(gone) = self.gone {
            let time = self.since(time, gone);
            return (1. - time.ramp(half, half), 1. - time.ramp(0., half));
        }
        if self.over_app { (time.ramp(0., half), time.ramp(half, half)) } else { (1., 1.) }
    }

    /// Lets go of the plans once the app is laid out behind them.
    pub(super) fn begin_closing(&mut self, time: &Time, cx: &mut Context<Self>) -> bool {
        let at = self.jobs.as_ref().and_then(|jobs| jobs.read(cx).places(self.lay));
        let rests = if self.from.is_some() { AFTER_HIM } else { 0. } + PLANS_THERE;
        let now = self.clock.now;
        let Some(closing) = self.closing.as_mut() else { return false };
        closing.at = at.or(closing.at);
        if self.step == Step::Closing {
            return false;
        }
        if at.is_none() && (now - closing.asked) as f32 >= LAID_OUT_IN {
            self.closing = None;
            self.go_away(cx);
            return false;
        }
        if at.is_none() || time.t < rests {
            time.moves(0., f32::INFINITY);
            return false;
        }
        // (A plan that does a job goes into its card, where it's in view to do so.)
        let (lay, scrolled) = (self.lay, f32::from(self.scroll.offset().y));
        let shown = |ix: usize| {
            let at = lay.tile(ix).moved(0., scrolled);
            at.y >= lay.wall_y - at.h / 2. && at.y + at.h <= lay.h
        };
        let agents: Vec<String> = self.jobs.as_ref().map(|jobs| jobs.read(cx).jobs().iter().filter_map(|job| job.agent.clone()).collect()).unwrap_or_default();
        if !lay.small {
            let rows = self.sign_ins.read(cx).tiles(cx);
            closing.cards = rows.iter().enumerate().filter(|(ix, row)| row.agent && shown(*ix) && agents.contains(&row.id.to_string())).map(|(_, row)| row.key.clone()).collect();
        }
        // (From here on he's the bot his chat is with, wherever he's drawn.)
        bot_face::becomes(CHIEF, &closing.him.0, cx);
        self.before = Some((self.step, time.t));
        (self.step, self.since, self.from) = (Step::Closing, self.clock.now, None);
        (self.hovered, self.at_keyboard, self.card) = (None, None, None);
        if let Some(says) = self.jobs.as_ref().map(|jobs| jobs.read(cx).says()) {
            self.announce(says);
        }
        true
    }

    /// Whether the plan of this key is on its way into a card.
    pub(super) fn into_card(&self, key: &SharedString) -> bool {
        self.closing.as_ref().is_some_and(|closing| closing.cards.contains(key))
    }

    /// Who he's drawn as, and the middle of what he's in.
    pub(super) fn who(&self) -> (SharedString, Look, f32) {
        match self.closing.as_ref().filter(|_| self.step == Step::Closing) {
            Some(closing) => (closing.him.0.clone(), closing.him.1.clone(), lerp(self.lay.mid(), closing.at.map_or(self.lay.mid(), |at| at.mid()), self.closed())),
            None => (CHIEF.into(), super::look(), self.lay.mid()),
        }
    }

    /// What's over the app while it closes.
    pub(super) fn close(&mut self, time: &Time, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let lay = self.lay;
        let Some((jobs, at)) = self.jobs.clone().zip(self.closing.as_ref().and_then(|closing| closing.at)) else { return Vec::new() };
        time.moves(FROM, FROM + CLOSES_IN);
        time.past(OVER);
        let (closed, mid) = (self.closed(), self.who().2);
        let surface = cx.theme().colors.surface;
        let mut all = Vec::new();

        // (From the sidebar's edge on, which is on its way.)
        let edge = at.x * closed;
        let covered = 1. - time.ramp(FROM, SHOWS_IN);
        let mut cover = |y: f32, h: f32| all.extend(shows(edge, y, lay.w - edge, covered, div().h(px(h)).bg(surface)));
        cover(0., title_bar::HEIGHT);
        let under = jobs.read(cx).ends_at().unwrap_or(lay.h);
        cover(under, lay.h - under);

        let going = time.ramp(0., PLANS_GO);
        if going < 1. {
            let plans = self.wall(&Time::at(LONG), (1. - going).min(0.999), window, cx);
            all.push(div().absolute().left(px(mid - lay.mid())).top_0().size_full().children(plans).into_any_element());
        }

        let rows = self.sign_ins.read(cx).tiles(cx);
        let scrolled = f32::from(self.scroll.offset().y);
        let mut tiles = Vec::new();
        for (ix, row) in rows.iter().enumerate() {
            if self.into_card(&row.key) {
                tiles.push((row.id.clone(), lay.tile(ix).moved(0., scrolled), Some(self.tile(row, cx).words(cx).into_any_element())));
            }
        }
        let told = Told { at, mid, time: time.clone(), tiles };
        all.extend(jobs.update(cx, |jobs, cx| jobs.draw(told, window, cx)));
        all
    }
}
