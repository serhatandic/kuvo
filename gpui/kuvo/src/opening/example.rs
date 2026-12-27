//! The example the opening tells while Kuvo sets itself up: one sentence turns into three pieces
//! of work and a question, which only the person answers. When each thing happens is here, and
//! nothing of it depends on how setup goes.

use gpui::{AnyElement, App, ClickEvent, Div, FocusHandle, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div, px};
use kuvo_ui::{
    ActiveTheme as _, Display, Icon, IconName, QuestionCard, Standing, StyledType as _, TypeSize, WorkCard,
    bot::State,
    icon::Mark,
    stage::{Place, Time, comes, crosses, ease_in_out, ease_out, ramp},
    theme::scaled,
    work_card::{self, CodeLine, Try, WORDS},
};

use super::lay::{ASK, Lay};
use crate::bot_face::Sight;

/// He wakes, says hello, and moves back; then the example.
pub const WAKES: f32 = 0.55;
pub const HI: f32 = 0.95;
pub const BACK: f32 = 2.7;
pub const BACK_IN: f32 = 1.05;
const TELL: f32 = 3.7;
/// What was said makes room for who's put on it.
const LIFTS: f32 = HANDS - 0.45;
pub const HANDS: f32 = 5.2;
const CHECK: f32 = 8.;
const AGAIN: f32 = 8.9;
const DECIDE: f32 = 10.1;
/// The question is there, and can be answered.
pub const ASKS: f32 = DECIDE + 0.5;
/// How long the answer is seen before it goes on.
pub const ANSWERED: f32 = 0.95;

/// (The first is his hello, which isn't the same for everyone.)
const CAPTIONS: [(f32, &str); 5] = [
    (HI, "Hi, I’m Chief."),
    (TELL - 0.15, "Tell me what needs doing."),
    (HANDS - 0.15, "I put your coding agents on it."),
    (CHECK, "I check what comes back."),
    (DECIDE, "And I ask you before it goes out."),
];
const SAID: &str = "Get Friday’s beta ready. Don’t publish it without me.";
const FIXED: &str = "Fixed and tested";
pub const ANSWERS: [&str; 2] = ["Publish it", "Let me try it first"];

struct Fix {
    /// The plan that runs it, by its tile's account: the card turns into that one.
    account: &'static str,
    service: &'static str,
    title: &'static str,
    on: &'static str,
}

const FIXES: [Fix; 3] = [
    Fix { account: "codex-cli", service: "codex", title: "Search is slow", on: if cfg!(target_os = "macos") { "Codex on the Mac mini" } else { "Codex on the laptop" } },
    Fix { account: "claude-code", service: "claude", title: "Sign-up forgets what you typed", on: if cfg!(target_os = "macos") { "Claude Code on this Mac" } else if cfg!(windows) { "Claude Code on this PC" } else { "Claude Code on this computer" } },
    Fix { account: "cursor", service: "cursor", title: "The calendar stays white", on: "Grok Build on the server" },
];

const TRIES: [Try; 3] = [
    Try { from: 5.9, name: "Before", secs: 4.1, good: false },
    Try { from: 7.25, name: "First try", secs: 1.9, good: false },
    Try { from: AGAIN, name: "Second try", secs: 0.2, good: true },
];
const CODE_FROM: f32 = 5.85;
const CODE: [(CodeLine, &str, f32); 7] = [
    (CodeLine::Same, "async function submit(form) {", 0.),
    (CodeLine::Goes, "  form.reset()", 1.),
    (CodeLine::Same, "  const saved = await save(form)", 0.1),
    (CodeLine::Same, "  if (!saved.ok) return saved", 0.2),
    (CodeLine::Comes, "  form.reset()", 1.75),
    (CodeLine::Same, "  open(\"/welcome\")", 0.3),
    (CodeLine::Same, "}", 0.4),
];

/// How one of the three stands, from when.
fn standings(ix: usize) -> Vec<(f32, Standing)> {
    let at_work = (0., Standing::AtWork("At work".into()));
    let done = |from| (from, Standing::Done(FIXED.into()));
    match ix {
        0 => vec![at_work, (CHECK + 0.2, Standing::Back("Sent back: still slow".into())), done(AGAIN + 0.45)],
        1 => vec![at_work, done(7.9)],
        _ => vec![at_work, done(7.6)],
    }
}

/// How the example is drawn at a moment.
pub struct Telling<'a> {
    pub lay: &'a Lay,
    pub time: &'a Time,
    /// Reduce Motion: things come where they are.
    pub still: bool,
    /// How much of it is still there as it goes (1: all of it).
    pub stay: f32,
}

/// The answer, once there is one, and what an answer does.
pub struct Asking<'a> {
    pub picked: Option<usize>,
    pub focus: &'a [FocusHandle; 2],
    pub answer: std::rc::Rc<dyn Fn(usize, &ClickEvent, &mut Window, &mut App)>,
}

/// What VoiceOver hears by now, and the state he's in.
pub fn said(t: f32, hello: &'static str) -> Option<&'static str> {
    CAPTIONS.iter().rposition(|(from, _)| *from <= t).map(|ix| if ix == 0 { hello } else { CAPTIONS[ix].1 })
}

pub fn state(t: f32) -> State {
    match t {
        t if t < WAKES => State::Asleep,
        t if t >= ASKS => State::NeedsYou,
        _ => State::Idle,
    }
}

/// Where he looks: at what's being told.
pub fn sight(lay: &Lay, t: f32, from: [f32; 2], still: bool) -> Sight {
    if t < BACK + 0.5 && !still {
        // (Near, his eyes are in the middle of the window.)
        return Sight::Along([if t > 1.75 && t < 2.2 { 0.09 } else { 0. }, -0.2]);
    }
    let card = |ix: usize| lay.work(ix, 0.).middle();
    let at = match t {
        t if t < TELL => return Sight::Free,
        t if t < LIFTS => [lay.mid() + 10., lay.alone_y + 20.],
        t if t < HANDS - 0.05 => [lay.mid() + 10., lay.said_y + 20.],
        t if t < HANDS + 0.3 => card(0),
        t if t < HANDS + 0.55 => card(1),
        t if t < HANDS + 1.1 => card(2),
        t if t < 6.9 => card(1),
        t if t < 7.7 => card(2),
        t if t < DECIDE - 0.1 => card(0),
        t if t < DECIDE + 0.7 => [lay.mid(), lay.ask_y + 40.],
        _ => return Sight::Free,
    };
    Sight::At(from, at)
}

/// Every moment at which he looks elsewhere or is in another state (noted, so it's drawn then).
pub fn turns(time: &Time) {
    for at in [WAKES, 1.75, 2.2, BACK + 0.5, TELL, LIFTS, HANDS - 0.05, HANDS + 0.3, HANDS + 0.55, HANDS + 1.1, 6.9, 7.7, DECIDE - 0.1, DECIDE + 0.5, DECIDE + 0.7] {
        time.past(at);
    }
}

/// How far the three are folded: done, they make room for the question.
fn folds(told: &Telling) -> f32 {
    match (told.lay.small, told.still) {
        (true, _) => 0.,
        (_, true) => f32::from(u8::from(told.time.past(DECIDE))),
        _ => ease_in_out(told.time.ramp(DECIDE - 0.1, 0.6)),
    }
}

/// The three as they stand now, for whoever turns them into something else, each with its plan's
/// account and what's in it (without its mark).
pub fn works(told: &Telling, cx: &App) -> [(&'static str, Place, AnyElement); 3] {
    let folds = folds(told);
    [0, 1, 2].map(|ix| (FIXES[ix].account, told.lay.work(ix, folds), work(told, ix, folds, false, cx)))
}

pub fn draw(told: &Telling, asking: &Asking, cx: &App) -> Vec<AnyElement> {
    let mut all = Vec::new();
    if told.stay >= 1. {
        all.extend(hands(told, cx));
    }
    all.extend(captions(told, cx));
    all.extend(sentence(told, cx));
    all.extend(question(told, asking, cx));
    all
}

/// Three agents, out of the one sentence.
fn hands(told: &Telling, cx: &App) -> Vec<AnyElement> {
    let (lay, time) = (told.lay, told.time);
    let folds = folds(told);
    // (In a small window the question takes their place.)
    let there = if lay.small { 1. - time.ramp(DECIDE, 0.2) } else { 1. };
    let plain = told.still || lay.small;
    [2, 0, 1]
        .into_iter()
        .filter_map(|ix| {
            let p = time.ramp(HANDS + 0.09 * ix as f32, 0.6);
            if p <= 0. || there <= 0. {
                return None;
            }
            let to = lay.work(ix, folds);
            let inner = work(told, ix, folds, true, cx);
            if plain {
                let card = div().absolute().left_0().top_0().opacity(ease_out(p) * there).child(framed(to, to, 1., inner, cx));
                return Some(card.into_any_element());
            }
            let from = Place::new(lay.mid() - 90. + 60. * ix as f32, lay.said_y + 4., 60., 32.);
            Some(framed(from.to(to, ease_out(p)), to, ramp(p, 0.4, 0.4), inner, cx).into_any_element())
        })
        .collect()
}

/// A card at a place that may be on its way: what's in it is as large as where it's going.
pub fn framed(now: Place, to: Place, ink: f32, inner: AnyElement, cx: &App) -> Div {
    now.frame()
        .rounded(px(work_card::CORNER))
        .bg(cx.theme().colors.elevated)
        .shadow(cx.theme().card_shadow())
        .child(div().absolute().left_0().top_0().size_full().rounded(px(work_card::CORNER)).overflow_hidden().child(div().absolute().left_0().top_0().w(px(to.w)).h(px(to.h.max(now.h))).opacity(ink).child(inner)))
}

/// What's in one of the three.
fn work(told: &Telling, ix: usize, folds: f32, with_mark: bool, cx: &App) -> AnyElement {
    let (fix, lay, k) = (&FIXES[ix], told.lay, told.lay.k);
    // (Without motion, what it came to is there at once.)
    let over = Time::over();
    let time = if told.still { &over } else { told.time };
    let mark = with_mark.then(|| Mark::of_service(fix.service).unwrap_or_else(|| Mark::opencode_provider(fix.service)).size(px(work_card::MARK * k)));
    let standing = work_card::standing(&standings(ix), time, k, cx);
    let card = |title: &'static str, on: &'static str| {
        let card = WorkCard::new(title, on).scale(k);
        match mark {
            Some(mark) => card.mark(mark),
            None => card,
        }
    };
    if lay.small {
        return card(fix.title, fix.on).one_line(true).foot(div().w(px(168. * k)).child(standing)).into_any_element();
    }
    let w = lay.work_w();
    let body = match ix {
        0 => work_card::tries(&TRIES, time, w, k, cx),
        1 => work_card::change(&CODE, &time.since(CODE_FROM), k, cx),
        _ => work_card::month("December", "2026", ease_in_out(time.ramp(6.75, 0.7)), w, 176. * k, k, cx),
    };
    let c = &cx.theme().colors;
    let line = || div().text_size(px(12. * k)).line_height(px(16. * k)).text_color(c.text_muted);
    let done = line().w(px(200. * k)).flex().items_center().gap(px(6. * k)).child(Icon::new(IconName::Check).size(work_card::icon_at(k * 0.9)).color(c.success)).child(FIXED);
    // (Folded, how it stands is what's left of it, in place of where it ran.)
    div()
        .relative()
        .w(px(w))
        .h(px(lay.card_h))
        .child(div().size_full().opacity(1. - ramp(folds, 0., 0.5)).child(WorkCard::new("", "").scale(k).body(body).foot(standing)))
        .child(div().absolute().left_0().top_0().size_full().child(card(fix.title, "")))
        .child(div().absolute().left(px(WORDS * k)).top(px(30.5 * k)).child(crosses(ramp(folds, 0.05, 0.9), true, line().child(fix.on), done)))
        .into_any_element()
}

/// The caption over the example, and before it who's talking.
fn captions(told: &Telling, cx: &App) -> Vec<AnyElement> {
    let (lay, time) = (told.lay, told.time);
    // (He says hello from near, in letters of his own.)
    let first = usize::from(!told.still);
    (first..CAPTIONS.len())
        .filter_map(|ix| {
            let (from, words) = CAPTIONS[ix];
            let gone = CAPTIONS.get(ix + 1).map_or(0., |(next, _)| time.ramp(next - 0.12, 0.14));
            let (size, line, up) = if lay.small { (scaled(px(24.)), scaled(px(30.)), 0.) } else { (px(32. * lay.k), px(38. * lay.k), 6.) };
            let caption = div().text_display(Display::Headline).text_size(size).line_height(line).text_color(cx.theme().colors.text).text_center().child(words);
            comes(0., lay.title_y - up, lay.w, ease_out(time.ramp(from, 0.28)) * (1. - gone) * told.stay, caption)
        })
        .collect()
}

/// What's said: large while it's all there is, then over the work it became.
fn sentence(told: &Telling, cx: &App) -> Option<AnyElement> {
    let (lay, c) = (told.lay, &cx.theme().colors);
    let (y, k) = lay.said(if told.still { 1. } else { ease_in_out(told.time.ramp(LIFTS, 0.5)) });
    let bubble = div().max_w(px(lay.w - 32.)).px(px(15. * k)).py(px(8. * k)).rounded(px(17. * k)).bg(c.bubble).text_size(px(14. * k)).line_height(px(21. * k)).text_color(c.text).child(SAID);
    comes(0., y, lay.w, ease_out(told.time.ramp(TELL, 0.3)) * told.stay, div().w_full().flex().justify_center().child(bubble))
}

/// The question, in the room the finished work left.
fn question(told: &Telling, asking: &Asking, cx: &App) -> Vec<AnyElement> {
    let (lay, time, k) = (told.lay, told.time, told.lay.k);
    let shows = ease_out(time.ramp(DECIDE + 0.38, 0.4)) * told.stay;
    if shows <= 0. {
        return Vec::new();
    }
    let mut card = QuestionCard::new("Friday’s beta is ready. Publish it?", "Three fixes, all tested", "Waits for you").scale(k).picked(asking.picked);
    for (ix, words) in ANSWERS.into_iter().enumerate() {
        let answer = asking.answer.clone();
        card = card.answer(SharedString::from(format!("opening-answer-{}", ix + 1)), words, asking.focus[ix].clone(), move |event, window, cx| answer(ix, event, window, cx));
    }
    let w = (480. * k).min(lay.w - 48.);
    let note = div().w_full().text_center().text_ui(TypeSize::Small).text_size(px(12.5 * k)).text_color(cx.theme().colors.text_muted).child("This one is an example. Pick either to go on.");
    comes(lay.mid() - w / 2., lay.ask_y, w, shows, card)
        .into_iter()
        .chain(comes(0., lay.ask_y + ASK * k, lay.w, ease_out(time.ramp(DECIDE + 0.95, 0.3)) * told.stay, note))
        .collect()
}

/// His hello from near, in his own ink, as strong as `stay` where he goes on from it.
pub fn hello(lay: &Lay, words: &'static str, time: &Time, stay: f32, cx: &App) -> Option<AnyElement> {
    let shows = ease_out(time.ramp(HI, 0.4)) * (1. - time.ramp(BACK, 0.22)) * stay;
    let size = (lay.w / 1240. * 68.).clamp(44., 84.);
    let words = div().w_full().text_center().text_ui(TypeSize::Title).semibold().text_size(px(size)).line_height(px(size * 1.18)).text_color(cx.theme().colors.art.bot.eye).child(words);
    let y = lay.h * 0.66;
    if time.t < HI {
        // (There unseen until then: making letters this large takes longer than a frame of his waking has.)
        return Some(div().absolute().left_0().top(px(y)).w(px(lay.w)).opacity(0.).child(words).into_any_element());
    }
    comes(0., y, lay.w, shows, words)
}
