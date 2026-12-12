//! One rule for file sizes and relative times. A box applies it when making a reply,
//! never when saving a record. The raw value remains the source for sorting and refreshes.

use serde_json::Value;

pub use crate::settings_pages::file_size;

/// What a session is called while it has no title of its own.
pub const UNTITLED_SESSION: &str = "New Session";

/// A session's name as everyone shows it: its title, or the words for one that has none. The title
/// itself stays what it is (none), so it can still be named, by someone or by itself.
pub fn session_title(title: Option<&str>) -> &str {
    title.filter(|title| !title.trim().is_empty()).unwrap_or(UNTITLED_SESSION)
}

const MINUTE: f64 = 60_000.;
const HOUR: f64 = 60. * MINUTE;
const DAY: f64 = 24. * HOUR;
const UNITS: [(f64, &str); 6] = [
    (365. * DAY, "y"),
    (30. * DAY, "mo"),
    (7. * DAY, "w"),
    (DAY, "d"),
    (HOUR, "h"),
    (MINUTE, "m"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeWords {
    /// For a compact row: "3h".
    pub short: String,
    /// With direction: "3h ago", "in 3h", "just now", "due now".
    pub words: String,
    /// First instant (Unix ms) at which these words change without a new reading.
    pub changes_at: Option<i64>,
}

fn valid(at: f64, now: f64) -> bool {
    at.is_finite() && at > 0. && now.is_finite() && now > 0.
}

/// A past timestamp, both arguments in Unix ms. Round down elapsed time; a clock
/// slightly ahead is "just now", never a negative age. No words for an unknown time.
pub fn age(at: f64, now: f64) -> Option<TimeWords> {
    if !valid(at, now) {
        return None;
    }
    let elapsed = (now - at).max(0.);
    for (index, (unit, suffix)) in UNITS.iter().enumerate() {
        if elapsed >= *unit {
            let count = (elapsed / unit).floor();
            let short = format!("{count}{suffix}");
            let next = ((count + 1.) * unit).min(if index == 0 {
                f64::INFINITY
            } else {
                UNITS[index - 1].0
            });
            return Some(TimeWords {
                words: format!("{short} ago"),
                short,
                changes_at: Some((at + next).ceil() as i64),
            });
        }
    }
    Some(TimeWords {
        short: "now".into(),
        words: "just now".into(),
        changes_at: Some((at + MINUTE).ceil() as i64),
    })
}

/// A scheduled timestamp, both arguments in Unix ms. Use the same units as an age;
/// round the final minute up so an upcoming wake is never called due early.
pub fn until(at: f64, now: f64) -> Option<TimeWords> {
    if !valid(at, now) {
        return None;
    }
    let ahead = at - now;
    if ahead <= 0. {
        return Some(TimeWords {
            short: "now".into(),
            words: "due now".into(),
            changes_at: None,
        });
    }
    let (short, change) = UNITS.iter().find(|(unit, _)| ahead >= *unit).map_or_else(
        || ("1m".into(), at),
        |(unit, suffix)| {
            let count = (ahead / unit).floor();
            let change = if *unit == MINUTE && count == 1. {
                at
            } else {
                (at - count * unit).floor() + 1.
            };
            (format!("{count}{suffix}"), change)
        },
    );
    Some(TimeWords {
        words: format!("in {short}"),
        short,
        changes_at: Some(change.ceil() as i64),
    })
}

/// A countdown someone waits on (a usage limit's reset), both arguments in Unix ms: two units
/// from an hour on ("2h 30m", "1d 4h"; "2h" on the hour), one under it ("25m"). Rounded down like
/// `until`, its final minute "1m"; "due now" once it's come.
pub fn countdown(at: f64, now: f64) -> Option<TimeWords> {
    if !valid(at, now) {
        return None;
    }
    let ahead = at - now;
    if ahead < HOUR {
        return until(at, now);
    }
    let (big, small, step) = if ahead >= DAY {
        ((DAY, "d"), (HOUR, "h"), HOUR)
    } else {
        ((HOUR, "h"), (MINUTE, "m"), MINUTE)
    };
    let steps = (ahead / step).floor();
    let (first, rest) = ((ahead / big.0).floor(), ((ahead % big.0) / small.0).floor());
    let short = if rest == 0. {
        format!("{first}{}", big.1)
    } else {
        format!("{first}{} {rest}{}", big.1, small.1)
    };
    Some(TimeWords {
        words: format!("in {short}"),
        short,
        changes_at: Some(((at - steps * step).floor() + 1.).ceil() as i64),
    })
}

#[derive(Clone, Copy)]
pub enum TimestampUnit {
    Milliseconds,
    Seconds,
}

#[derive(Clone, Copy)]
pub enum Direction {
    Past,
    Future,
}

/// Add the two forms beside an explicitly named raw timestamp. Return its next
/// display change for a followed list.
pub fn time_fields(
    row: &mut Value,
    field: &str,
    unit: TimestampUnit,
    now: f64,
    direction: Direction,
) -> Option<i64> {
    let time = row[field].as_f64().and_then(|at| {
        let at = match unit {
            TimestampUnit::Milliseconds => at,
            TimestampUnit::Seconds => at * 1000.,
        };
        match direction {
            Direction::Future => until(at, now),
            Direction::Past => age(at, now),
        }
    });
    let fields = row.as_object_mut()?;
    let words = format!("{field}Words");
    let short = format!("{field}Short");
    if let Some(time) = time {
        fields.insert(words, time.words.into());
        fields.insert(short, time.short.into());
        time.changes_at
    } else {
        fields.remove(&words);
        fields.remove(&short);
        None
    }
}

/// Add words beside a known byte count. Missing metadata stays missing.
pub fn size_fields(row: &mut Value) {
    let size = row["size"].as_u64();
    if let Some(fields) = row.as_object_mut() {
        if let Some(size) = size {
            fields.insert("sizeWords".into(), file_size(size).into());
        } else {
            fields.remove("sizeWords");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_without_a_title_is_still_called_something() {
        assert_eq!(session_title(Some("Fix the sign-up form")), "Fix the sign-up form");
        for none in [None, Some(""), Some("  ")] {
            assert_eq!(session_title(none), "New Session");
        }
    }

    #[test]
    fn words_accompany_only_known_raw_values() {
        let now = 1_800_000_000_000.;
        let mut row =
            serde_json::json!({"size": 1_234_567_890u64, "at": (now - 3.5 * HOUR) / 1000.});
        let raw = row.clone();
        size_fields(&mut row);
        time_fields(&mut row, "at", TimestampUnit::Seconds, now, Direction::Past);
        assert_eq!(row["sizeWords"], "1.2 GB");
        assert_eq!(row["atWords"], "3h ago");
        assert_eq!(
            (row["size"].clone(), row["at"].clone()),
            (raw["size"].clone(), raw["at"].clone())
        );
        // An old peer's missing fact must not keep stale display words.
        row["size"] = Value::Null;
        row["at"] = Value::Null;
        size_fields(&mut row);
        assert_eq!(
            time_fields(&mut row, "at", TimestampUnit::Seconds, now, Direction::Past),
            None
        );
        assert_eq!(row.get("sizeWords"), None);
        assert_eq!(row.get("atWords"), None);
        assert_eq!(row.get("atShort"), None);
    }

    #[test]
    fn all_relative_times_use_the_same_units_and_change_at_their_boundary() {
        let now = 1_800_000_000_000.;
        for (elapsed, short, words, next) in [
            (0., "now", "just now", MINUTE),
            (MINUTE, "1m", "1m ago", MINUTE),
            (59. * MINUTE, "59m", "59m ago", MINUTE),
            (HOUR, "1h", "1h ago", HOUR),
            (6. * DAY, "6d", "6d ago", DAY),
            (29. * DAY, "4w", "4w ago", DAY),
            (364. * DAY, "12mo", "12mo ago", DAY),
            (365. * DAY, "1y", "1y ago", 365. * DAY),
        ] {
            let time = age(now - elapsed, now).unwrap();
            assert_eq!(
                (time.short.as_str(), time.words.as_str(), time.changes_at),
                (short, words, Some((now + next) as i64))
            );
        }
        assert_eq!(age(now + MINUTE, now).unwrap().words, "just now");
        assert_eq!(age(0., now), None);
        assert_eq!(age(f64::NAN, now), None);
        assert_eq!(until(now + 1., now).unwrap().words, "in 1m");
        assert_eq!(until(now + 3. * HOUR, now).unwrap().short, "3h");
        assert_eq!(until(now, now).unwrap().words, "due now");
        assert_eq!(
            until(now + 3. * HOUR, now).unwrap().changes_at,
            Some(now as i64 + 1)
        );
    }

    #[test]
    fn a_countdown_keeps_its_minutes_from_an_hour_on() {
        let now = 1_800_000_000_000.;
        let short = |ahead: f64| countdown(now + ahead, now).unwrap().short;
        assert_eq!(short(2. * HOUR + 30. * MINUTE), "2h 30m");
        assert_eq!(short(2. * HOUR), "2h");
        assert_eq!(short(DAY + 4. * HOUR + 10. * MINUTE), "1d 4h");
        assert_eq!(short(3. * DAY), "3d");
        assert_eq!(short(25. * MINUTE), "25m");
        assert_eq!(short(30_000.), "1m");
        assert_eq!(countdown(now + 2. * HOUR + 30. * MINUTE, now).unwrap().words, "in 2h 30m");
        assert_eq!(countdown(now, now).unwrap().words, "due now");
        // Its words change as the next minute (or hour, a day out) passes.
        let at = now + 2. * HOUR + 30. * MINUTE + 20_000.;
        assert_eq!(countdown(at, now).unwrap().changes_at, Some((now + 20_000.) as i64 + 1));
        let at = now + DAY + 4. * HOUR + 600_000.;
        assert_eq!(countdown(at, now).unwrap().changes_at, Some((now + 600_000.) as i64 + 1));
    }
}
