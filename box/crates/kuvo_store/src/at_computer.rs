//! Whether the person is at one of their computers: the three answers there are, and how an agent
//! is told. How it's known is `kuvo_peers::at_computer`.

use jiff::{Timestamp, tz::{Offset, TimeZone}};

/// What a wake-up's name ends in when it waits for the person instead of a time.
pub const BACK: &str = "back";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Presence {
    /// One of their computers is in use now.
    Here,
    /// None is, since then (Unix ms), as the clock reads on the computer they left last (its
    /// seconds east of UTC).
    Away { since: i64, offset: i32 },
    /// Kuvo can't tell, or can't yet.
    #[default]
    Unknown,
}

impl Presence {
    /// The line on a message that comes to an agent without the person. Said each time, so an
    /// earlier one never stands.
    pub fn line(self, now: i64) -> String {
        match self {
            Self::Here => "[The user is at a computer now. If you need them, ask here, briefly.]".into(),
            Self::Away { since, offset } => format!(
                "[The user has been away from their computers since {}. Carry on with what doesn't need them and collect your questions. user_at_computer can wake you once when they're back.]",
                clock(since, offset, now)
            ),
            Self::Unknown => "[Kuvo can't tell whether the user is at a computer.]".into(),
        }
    }

    /// The answer to an agent that asks.
    pub fn told(self, now: i64) -> String {
        match self {
            Self::Away { since, offset } => format!("The user has been away from their computers since {}.", clock(since, offset, now)),
            _ => self.line(now).trim_matches(['[', ']']).to_owned(),
        }
    }

    /// The line on a wake-up that waited for the person.
    pub fn back_line(self, now: i64) -> String {
        match self {
            Self::Here => "[The user is back. Other agents may have been woken too, so give one short summary.]".into(),
            // (Gone again before this one's turn came.)
            _ => self.line(now),
        }
    }
}

/// Whether a wake-up by this name waited for the person.
pub fn waited_for_return(occurrence: &str) -> bool {
    occurrence.rsplit_once('-').is_some_and(|(rest, last)| last == BACK && rest.contains('-'))
}

/// "14:05", "yesterday 22:40", "Dec 20, 22:40".
pub fn clock(at: i64, offset: i32, now: i64) -> String {
    let zone = Offset::from_seconds(offset).map_or(TimeZone::UTC, TimeZone::fixed);
    let zoned = |ms| Timestamp::from_millisecond(ms).unwrap_or_default().to_zoned(zone.clone());
    let (at, now) = (zoned(at), zoned(now));
    let time = at.strftime("%H:%M");
    if at.date() == now.date() {
        time.to_string()
    } else if now.date().yesterday().is_ok_and(|yesterday| yesterday == at.date()) {
        format!("yesterday {time}")
    } else {
        format!("{}, {time}", at.strftime("%b %-d"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_is_in_the_persons_own_time_with_the_day_when_it_isnt_today() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap().as_millisecond();
        let istanbul = 3 * 3600;
        let now = at("2026-12-23T07:00:00Z");
        for (since, words) in [
            ("2026-12-23T06:05:00Z", "09:05"),
            // (Today there, though still yesterday in UTC.)
            ("2026-12-22T21:10:00Z", "00:10"),
            ("2026-12-22T19:40:00Z", "yesterday 22:40"),
            ("2026-12-20T19:40:00Z", "Dec 20, 22:40"),
        ] {
            assert_eq!(clock(at(since), istanbul, now), words);
        }
        assert!(Presence::Away { since: at("2026-12-22T19:40:00Z"), offset: istanbul }.line(now).contains("since yesterday 22:40."));
    }

    #[test]
    fn only_a_wake_up_that_waited_for_the_person_says_they_are_back() {
        assert!(waited_for_return("1800000000-Abc-back"));
        for other in ["1800000000-Abc", "1800000000-back", "1800000000-Abc-1d@0900", "watch:back", ""] {
            assert!(!waited_for_return(other), "{other}");
        }
        let away = Presence::Away { since: 0, offset: 0 };
        assert!(Presence::Here.back_line(0).starts_with("[The user is back."));
        assert_eq!(away.back_line(0), away.line(0));
    }
}
