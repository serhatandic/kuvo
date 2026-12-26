//! A sandbox checkout's spot while it's paid for: how long it's still reserved, counted down from
//! the service's own time, and what holds once it isn't. A checkout can be paid in every state.

use std::time::{Duration, Instant};

use gpui::{App, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, div};
use kuvo_box::plans::{Reservation, Spot};
use kuvo_ui::{ActiveTheme as _, StyledType as _, TextRow, TypeSize, theme::{MEDIUM, space}};

/// From when on it's said to be almost up.
const LAST: Duration = Duration::from_secs(60);
/// A reading this close to what's counted here changes nothing, so the time never jumps by a second.
const CLOSE: Duration = Duration::from_secs(2);

/// How the spot stands, as last read and counted since.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kept {
    /// Until then, by a clock that only runs forward: the computer's date may be off or change.
    Until(Instant),
    /// It ran out. Whether there's still room, once that's been read.
    Ended { room: Option<bool> },
    Never { room: bool },
}

impl Kept {
    pub fn read(reservation: Reservation, was: Option<Kept>, now: Instant) -> Kept {
        match (reservation.state, reservation.seconds_left) {
            (Spot::Held, Some(left)) => {
                let until = now + Duration::from_secs(left.into());
                match was {
                    Some(Kept::Until(at)) if at.max(until) - at.min(until) <= CLOSE => Kept::Until(at),
                    _ => Kept::Until(until),
                }
            }
            (Spot::None, _) => Kept::Never { room: reservation.room },
            _ => Kept::Ended { room: Some(reservation.room) },
        }
    }

    /// What's left at `now`, none once it isn't reserved.
    pub fn left(self, now: Instant) -> Option<Duration> {
        let Kept::Until(until) = self else { return None };
        Some(until.saturating_duration_since(now)).filter(|left| !left.is_zero())
    }

    /// Others took the room meanwhile.
    pub fn sold_out(self) -> bool {
        matches!(self, Kept::Ended { room: Some(false) } | Kept::Never { room: false })
    }
}

/// "4:12", a second begun counting whole.
pub(super) fn clock(left: Duration) -> String {
    let seconds = left.as_millis().div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The spot under the order: its time, and what happens at zero and what can be done then.
pub(super) fn row(kept: Kept, now: Instant, several: bool, cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let left = kept.left(now);
    let last = left.is_some_and(|left| left <= LAST);
    let (title, line): (&'static str, &'static str) = match kept {
        Kept::Until(_) if last => ("Reserved for you", "Almost up. You can still pay after that, but others can take the spot."),
        Kept::Until(_) => ("Reserved for you", "After that others can take the spot. You can still pay then."),
        Kept::Ended { room: Some(true) } if several => ("Your reservation ended", "There’s still room. Pay in your browser and the sandboxes are yours."),
        Kept::Ended { room: Some(true) } => ("Your reservation ended", "There’s still room. Pay in your browser and the sandbox is yours."),
        Kept::Ended { .. } => ("Your reservation ended", "You can still pay in your browser."),
        Kept::Never { .. } => ("Not reserved this time", "Today’s reservations from your account or network are used up. You can still buy: just pay in your browser."),
    };
    let time = left.map(|left| {
        div().debug_selector(move || format!("checkout-{}-{}", if last { "last" } else { "time" }, clock(left)))
            .tabular().text_color(if last { c.warning_text } else { c.text }).child(SharedString::from(clock(left)))
    });
    let row = TextRow::wrapping("checkout-spot", title).debug_selector("checkout-spot").text_size(TypeSize::Body).font_weight(MEDIUM);
    div()
        .flex().flex_col().gap(space::S1)
        .child(match time { Some(time) => row.trailing(time), None => row })
        .child(div().debug_selector(move || format!("checkout-spot-{line}")).text_ui(TypeSize::Small).text_color(c.text_muted).child(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(left: u32) -> Reservation {
        Reservation { state: Spot::Held, seconds_left: Some(left), room: true }
    }

    #[test]
    fn the_time_follows_the_services_and_never_jumps_by_a_second() {
        let now = Instant::now();
        let first = Kept::read(held(300), None, now);
        assert_eq!(first.left(now).map(clock).as_deref(), Some("5:00"));
        // Read three seconds later, a second off either way: counted on as it was.
        let later = now + Duration::from_secs(3);
        assert_eq!(Kept::read(held(296), Some(first), later), first);
        // This computer slept meanwhile, so its own count stood still: the service's time holds.
        assert_eq!(Kept::read(held(41), Some(first), later).left(later).map(clock).as_deref(), Some("0:41"));
        assert_eq!(first.left(now + Duration::from_millis(299_100)).map(clock).as_deref(), Some("0:01"));
        assert_eq!(first.left(now + Duration::from_secs(300)), None);
    }

    #[test]
    fn room_counts_only_once_it_has_been_read() {
        assert!(!Kept::Ended { room: None }.sold_out());
        assert!(Kept::read(Reservation { state: Spot::Ended, seconds_left: None, room: false }, None, Instant::now()).sold_out());
        assert!(!Kept::read(Reservation { state: Spot::None, seconds_left: None, room: true }, None, Instant::now()).sold_out());
    }
}
