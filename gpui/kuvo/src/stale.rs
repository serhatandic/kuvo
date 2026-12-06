//! A page that shows another computer's data while that computer isn't answering (#994, the rule
//! settled 2026-12-06): the last data shown at once, never dimmed, with one quiet line in the
//! window's box's words (`kuvo/computers/stale`): offline, still updating, or a refresh that
//! failed; and an empty state where nothing was read yet. One shared state ([`Fresh`]) and three
//! drawn forms: [`bar`] under a single computer's page title, [`note`] on a computer's own section
//! of a page with several, and [`unreached`] for the empty state.
//!
//! What's decided here is only what's drawn: when what's shown was read, what the page saw of
//! its last read, and the timers (a read slow past [`SLOW`], silent tries every [`AGAIN`]). Which
//! words, whether it's offline, and whether its changes are off, are the box's.

use std::time::Duration;

use gpui::{AnyElement, App, ClickEvent, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{
    ActiveTheme as _, Button, ButtonSize, Icon, IconName, IconSize, StyledType as _, TypeSize,
    small::spinner,
    theme::{radius, space},
};

pub use kuvo_box::stale::{Line, Seen};

/// How long a read is on its way before the page says it's updating.
pub const SLOW: Duration = Duration::from_millis(1500);
/// How often a page whose computer didn't answer tries again by itself, quietly.
pub const AGAIN: Duration = Duration::from_secs(30);

/// The clock times are said on: this device's time zone.
pub fn zone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into())
}

/// What the line is asked for: what was seen, when the data shown is from, and whether Try Again
/// just failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub seen: Seen,
    pub since: Option<f64>,
    pub tried: bool,
}

/// How one computer's page stands with what it shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fresh {
    /// When what's shown was read (ms since 1970); none: nothing was read yet.
    read_at: Option<f64>,
    /// What the last read saw, where it got no answer (none: it answered, or it's on its way).
    seen: Option<Seen>,
    /// A read is on its way, past [`SLOW`], with something shown meanwhile.
    slow: bool,
    /// Try Again is under way.
    retrying: bool,
    /// Try Again failed again just now.
    tried: bool,
    /// The box's line, for what was last asked.
    line: Option<Line>,
    asked: Option<Ask>,
}

impl Fresh {
    /// It answered (at `now`): what's shown is new, and the line goes.
    pub fn answered(&mut self, now: f64) {
        *self = Fresh { read_at: Some(now), ..Fresh::default() };
    }

    /// A read got no answer (or the box says the computer is away): what was read before stays.
    /// `shown`: the page has something read to show (else it's the empty state).
    pub fn failed(&mut self, shown: bool) {
        self.seen = Some(if shown { Seen::Failed } else { Seen::Never });
        self.slow = false;
    }

    /// The reads on their way all ended: it's no longer updating.
    pub fn settled(&mut self) {
        self.slow = false;
    }

    /// The reads behind Try Again or "updating" ended without saying anything of the computer's
    /// reach (dropped as the page turned to another connection, or answered with a no): neither is
    /// said any more, and Try Again can be pressed again.
    pub fn settle_retry(&mut self) {
        self.retrying = false;
        self.slow = false;
    }

    /// A quiet try again by itself: "Tried just now" no longer holds.
    pub fn untried(&mut self) {
        self.tried = false;
    }

    /// The line is asked for again, even for what was asked before.
    pub fn ask_again(&mut self) {
        self.asked = None;
    }

    /// A read is still on its way past [`SLOW`]: said only where something is shown meanwhile and
    /// nothing worse is said already.
    pub fn slow(&mut self) {
        if self.read_at.is_some() && self.seen.is_none() && !self.retrying {
            self.slow = true;
        }
    }

    /// Try Again was pressed: it says Refreshing… until the read ends.
    pub fn retrying(&mut self) {
        self.retrying = true;
    }

    /// Try Again ended without an answer: the line comes back, saying it was tried just now.
    pub fn tried(&mut self, shown: bool) {
        self.retrying = false;
        self.tried = true;
        self.failed(shown);
    }

    pub fn is_retrying(&self) -> bool {
        self.retrying
    }

    /// Something was read at some time.
    pub fn has_data(&self) -> bool {
        self.read_at.is_some()
    }

    /// The last read got no answer: it's tried again by itself, quietly.
    pub fn needs_again(&self) -> bool {
        self.seen.is_some()
    }

    /// What the box is to be asked for now, where it's not what was asked last.
    pub fn ask(&self) -> Option<Ask> {
        let seen = self.seen.or(self.slow.then_some(Seen::Slow))?;
        let ask = Ask { seen, since: self.read_at, tried: self.tried };
        (self.asked.as_ref() != Some(&ask)).then_some(ask)
    }

    /// The box is asked for `ask`'s line.
    pub fn asking(&mut self, ask: Ask) {
        self.asked = Some(ask);
    }

    /// The box's line for `ask`, where it's still what's wanted.
    pub fn take(&mut self, ask: &Ask, line: Option<Line>) {
        if self.asked.as_ref() == Some(ask) && (self.seen.is_some() || self.slow) {
            self.line = line;
        }
    }

    /// The line to draw now, where there is one.
    pub fn line(&self) -> Option<&Line> {
        self.line.as_ref().filter(|_| self.seen.is_some() || self.slow)
    }

    /// The page's controls that change the computer stay on: off only where the box says so.
    pub fn writes(&self) -> bool {
        self.line().is_none_or(|line| line.writes)
    }
}

/// The right end of the line: Try Again as a ghost button, Refreshing… with a small spinner while
/// it's under way, and "Tried just now" before it after it failed again.
fn retry(id: &str, line: &Line, retrying: bool, on_retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> Option<AnyElement> {
    let c = &cx.theme().colors;
    let label = line.retry.clone()?;
    if retrying {
        let words = line.retrying.clone().unwrap_or_default();
        return Some(
            div()
                .debug_selector({ let id = format!("{id}-refreshing"); move || id })
                .flex_none()
                .flex()
                .items_center()
                .gap(space::S1)
                .px(space::S2)
                .h(px(24.))
                .child(spinner(SharedString::from(format!("{id}-spinner")), IconSize::XSmall, c.text_muted))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words))
                .into_any_element(),
        );
    }
    let tried = line.tried.clone().map(|tried| div().debug_selector({ let id = format!("{id}-tried"); move || id }).text_ui(TypeSize::Small).text_color(c.text_faint).child(tried));
    Some(
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(space::S2)
            .children(tried)
            .child(Button::new(SharedString::from(format!("{id}-retry")), label).ghost().size(ButtonSize::Small).on_click(on_retry))
            .into_any_element(),
    )
}

/// The slim bar under a single computer's page title (its Settings, its page): a muted surface,
/// one small clock, the box's words, and Try Again at its end.
pub fn bar(id: &str, line: &Line, retrying: bool, on_retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let retry = retry(id, line, retrying, on_retry, cx);
    div()
        .debug_selector({ let id = id.to_owned(); move || id })
        .w_full()
        .min_h(px(36.))
        .flex()
        .items_center()
        .gap(space::S2)
        .pl(space::S3)
        .pr(space::S1)
        .py(space::S1)
        .rounded(radius::NAV)
        // (A quiet wash of the text's own color: a surface on every theme, never an alarm.)
        .bg(c.text.opacity(0.05))
        .child(Icon::new(IconName::Clock).size(IconSize::XSmall).color(c.icon))
        .child(div().debug_selector({ let id = format!("{id}-words"); move || id }).flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(line.words.clone()))
        .children(retry)
        .into_any_element()
}

/// The same line on one computer's section of a page with several (its row in a list, its part of
/// a sheet): no surface of its own, so the computers that answer don't look stale beside it.
pub fn note(id: &str, line: &Line, retrying: bool, on_retry: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let retry = on_retry.and_then(|on_retry| retry(id, line, retrying, on_retry, cx));
    div()
        .debug_selector({ let id = id.to_owned(); move || id })
        .w_full()
        .flex()
        .items_center()
        .gap(space::S2)
        .child(Icon::new(IconName::Clock).size(IconSize::XSmall).color(c.text_faint))
        .child(div().debug_selector({ let id = format!("{id}-words"); move || id }).flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(line.words.clone()))
        .children(retry)
        .into_any_element()
}

/// Nothing was read yet: a quiet empty state, centred, in the box's words, with Try Again (never a
/// blank page).
pub fn unreached(id: &str, line: &Line, retrying: bool, on_retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let title = line.title.clone().unwrap_or_else(|| line.words.clone());
    let detail = line.detail.clone();
    let button = line.retry.clone().map(|label| {
        if retrying {
            div()
                .debug_selector({ let id = format!("{id}-refreshing"); move || id })
                .flex()
                .items_center()
                .gap(space::S1)
                .h(px(28.))
                .child(spinner(SharedString::from(format!("{id}-spinner")), IconSize::XSmall, c.text_muted))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line.retrying.clone().unwrap_or_default()))
                .into_any_element()
        } else {
            Button::new(SharedString::from(format!("{id}-retry")), label).size(ButtonSize::Small).on_click(on_retry).into_any_element()
        }
    });
    div()
        .debug_selector({ let id = id.to_owned(); move || id })
        .h(px(560.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(space::S3)
        .child(div().flex().items_center().justify_center().size(px(48.)).rounded(radius::PILL).bg(c.sunken).child(Icon::new(IconName::Computer).size(IconSize::Card).color(c.icon)))
        .child(div().debug_selector({ let id = format!("{id}-title"); move || id }).text_center().text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
        .when_some(detail, |d, detail| d.child(div().max_w(px(420.)).text_center().text_ui(TypeSize::Body).text_color(c.text_muted).child(detail)))
        .when_some(line.tried.clone().filter(|_| !retrying), |d, tried| d.child(div().debug_selector({ let id = format!("{id}-tried"); move || id }).text_ui(TypeSize::Small).text_color(c.text_faint).child(tried)))
        .children(button.map(|button| div().pt(space::S1).child(button)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(state: &str, writes: bool) -> Line {
        Line { computer: "k".into(), state: state.into(), words: "w".into(), writes, ..Line::default() }
    }

    #[test]
    fn a_failed_read_keeps_what_was_read_and_asks_once_for_the_line() {
        let mut fresh = Fresh::default();
        fresh.answered(1000.);
        assert!(fresh.ask().is_none(), "nothing to say while it answers");
        fresh.failed(true);
        let ask = fresh.ask().expect("asked");
        assert_eq!(ask, Ask { seen: Seen::Failed, since: Some(1000.), tried: false });
        fresh.asking(ask.clone());
        assert!(fresh.ask().is_none(), "asked once");
        fresh.take(&ask, Some(line("offline", false)));
        assert!(!fresh.writes());
        fresh.answered(2000.);
        assert!(fresh.line().is_none() && fresh.writes(), "the line goes once it answers");
    }

    #[test]
    fn slow_is_said_only_with_something_shown_and_nothing_worse() {
        let mut fresh = Fresh::default();
        fresh.slow();
        assert!(fresh.ask().is_none());
        fresh.failed(false);
        assert_eq!(fresh.ask().map(|ask| ask.seen), Some(Seen::Never));
        fresh.answered(5.);
        fresh.slow();
        assert_eq!(fresh.ask().map(|ask| ask.seen), Some(Seen::Slow));
    }

    #[test]
    fn try_again_failing_says_it_was_tried() {
        let mut fresh = Fresh::default();
        fresh.answered(5.);
        fresh.failed(true);
        fresh.retrying();
        assert!(fresh.is_retrying());
        fresh.tried(true);
        assert!(!fresh.is_retrying());
        assert_eq!(fresh.ask(), Some(Ask { seen: Seen::Failed, since: Some(5.), tried: true }));
    }
}
