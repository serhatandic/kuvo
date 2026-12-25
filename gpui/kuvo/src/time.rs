//! Times as the screens say them.

use std::time::{SystemTime, UNIX_EPOCH};

use kuvo_box::display_words::{self, TimeWords};
pub use kuvo_box::display_words::Direction;

/// Now, in ms since 1970.
pub fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |since| since.as_millis() as f64)
}

/// How long ago (`Past`) or until (`Future`) `at` is, at `now` (both ms since 1970), by the box's
/// one rule: `short` "3h" ("now"), `words` "3h ago" ("just now"); a future time is a countdown
/// someone waits on, "2h 30m" and "in 2h 30m" ("due now"). Both empty for a time that isn't known.
/// The one relative time this app words itself: for a time its box doesn't word yet, or one that
/// has to tick on screen between the box's answers (how long a computer has been away, a usage
/// window's reset).
pub fn relative(at: f64, now: f64, direction: Direction) -> TimeWords {
    match direction {
        Direction::Past => display_words::age(at, now),
        Direction::Future => display_words::countdown(at, now),
    }
    .unwrap_or(TimeWords { short: String::new(), words: String::new(), changes_at: None })
}

/// The days from 1970-01-01 to a day of the calendar.
pub fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The day of the calendar that many days from 1970-01-01: its year, month and day.
pub fn civil(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// A day as the box writes one (`YYYY-MM-DD`), read as its days from 1970-01-01.
pub fn parse_day(day: &str) -> Option<i64> {
    let mut parts = day.split('-');
    let (year, month, date) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || month.len() != 2 || date.len() != 2 {
        return None;
    }
    let (year, month, date): (i64, i64, i64) = (year.parse().ok()?, month.parse().ok()?, date.parse().ok()?);
    ((1..=12).contains(&month) && (1..=31).contains(&date)).then(|| day_number(year, month, date))
}

/// The day `offset` days after the one a clock `ahead` seconds of UTC shows at `ms`, as the box
/// writes a day (`YYYY-MM-DD`).
pub fn day(ms: f64, ahead: i64, offset: i64) -> String {
    let (year, month, date) = civil(((ms / 1000.) as i64 + ahead).div_euclid(86_400) + offset);
    format!("{year:04}-{month:02}-{date:02}")
}

/// The day `offset` days after `day` (as the box writes one); none where `day` can't be read.
pub fn day_after(day: &str, offset: i64) -> Option<String> {
    let (year, month, date) = civil(parse_day(day)? + offset);
    Some(format!("{year:04}-{month:02}-{date:02}"))
}

/// A due day in a few words, seen from `today` (both `YYYY-MM-DD`): "Today", "Tomorrow",
/// "Yesterday", else "Nov 16" (with its year where it isn't this one). One this can't read is
/// shown as written.
pub fn due_words(due: &str, today: &str) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (Some(day), Some(now)) = (parse_day(due), parse_day(today)) else { return due.to_owned() };
    match day - now {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ => {
            let ((year, month, date), (this_year, _, _)) = (civil(day), civil(now));
            let month = MONTHS[(month - 1) as usize];
            if year == this_year { format!("{month} {date}") } else { format!("{month} {date}, {year}") }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_never_said_to_end_too_early() {
        let minute = 1_794_622_380_000.;
        assert_eq!(clock_after(minute), clock(minute));
        assert_eq!(clock_after(minute + 1.), clock(minute + 60_000.));
    }

    #[test]
    fn a_due_day_reads_from_today() {
        // 2026-11-14T02:13:20Z; a clock three hours behind UTC still shows the 13th.
        let ms = 1_794_622_400_000.0;
        assert_eq!((day(ms, 0, 0), day(ms, -3 * 3600, 0), day(ms, 0, 7), day(ms, 0, 20)), ("2026-11-14".into(), "2026-11-13".into(), "2026-11-21".into(), "2026-12-04".into()));
        assert_eq!(civil(day_number(2028, 2, 29)), (2028, 2, 29));
        let words = |due: &str| due_words(due, "2026-11-14");
        assert_eq!((words("2026-11-14"), words("2026-11-15"), words("2026-11-13"), words("2026-11-30"), words("2027-01-02"), words("soon")), ("Today".into(), "Tomorrow".into(), "Yesterday".into(), "Nov 30".into(), "Jan 2, 2027".into(), "soon".into()));
        assert_eq!(parse_day("2026-13-01"), None);
        assert_eq!((day_after("2026-12-30", 7), day_after("today", 1)), (Some("2027-01-06".into()), None));
    }
}

/// The time of day `ms` (since 1970) was on this computer's clock: "14:05".
pub fn clock(ms: f64) -> String {
    let seconds = (ms / 1000.) as i64;
    let of_day = (seconds + crate::pasted::utc_offset(seconds)).rem_euclid(86_400);
    format!("{:02}:{:02}", of_day / 3600, of_day % 3600 / 60)
}

/// The time of day something ends, for a wait ("It goes on at 14:06."): the minute after `ms`, so
/// it's never said too early.
pub fn clock_after(ms: f64) -> String {
    clock((ms / 60_000.).ceil() * 60_000.)
}

/// When `ms` was, as a message's card says it at `now`: the time of day on the same day, with its
/// day before ("14 Nov, 12:24"), and its year in another year.
pub fn when(ms: f64, now: f64) -> String {
    let local = |ms: f64| {
        let seconds = (ms / 1000.) as i64;
        seconds + crate::pasted::utc_offset(seconds)
    };
    let (then, today) = (local(ms).div_euclid(86_400), local(now).div_euclid(86_400));
    if then == today {
        return clock(ms);
    }
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let ((year, month, day), (this_year, _, _)) = (civil(then), civil(today));
    let month = MONTHS[(month as usize).clamp(1, 12) - 1];
    if year == this_year { format!("{day} {month}, {}", clock(ms)) } else { format!("{day} {month} {year}, {}", clock(ms)) }
}

/// A moment on a usage card: its time of day today ("17:45"), with its weekday within the week
/// ahead ("Thu 09:00"), else its date ("Nov 30, 09:00").
pub fn moment(ms: f64, now: f64) -> String {
    let local = |ms: f64| {
        let seconds = (ms / 1000.) as i64;
        (seconds + crate::pasted::utc_offset(seconds)).div_euclid(86_400)
    };
    let (then, today) = (local(ms), local(now));
    if then == today {
        return clock(ms);
    }
    if then > today && then - today < 7 {
        let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][then.rem_euclid(7) as usize];
        return format!("{weekday} {}", clock(ms));
    }
    format!("{}, {}", date(ms, now), clock(ms))
}

/// A day and its time, as a box's `day` word says it: "Today at 04:00", "Yesterday at 04:00",
/// else its date ("Dec 3 at 04:00").
pub fn day_at(ms: f64, now: f64) -> String {
    let local = |ms: f64| {
        let seconds = (ms / 1000.) as i64;
        (seconds + crate::pasted::utc_offset(seconds)).div_euclid(86_400)
    };
    let day = match local(now) - local(ms) {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => date(ms, now),
    };
    format!("{day} at {}", clock(ms))
}

/// When a message was written: its time of day today, else with its day ("Yesterday at 23:41").
pub fn said_at(ms: f64, now: f64) -> String {
    let at = day_at(ms, now);
    at.strip_prefix("Today at ").map(str::to_owned).unwrap_or(at)
}

/// A day on a usage card: "Nov 30", with its year in another year ("Jan 2, 2027").
pub fn date(ms: f64, now: f64) -> String {
    let local = |ms: f64| {
        let seconds = (ms / 1000.) as i64;
        (seconds + crate::pasted::utc_offset(seconds)).div_euclid(86_400)
    };
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let ((year, month, day), (this_year, _, _)) = (civil(local(ms)), civil(local(now)));
    let month = MONTHS[(month as usize).clamp(1, 12) - 1];
    if year == this_year { format!("{month} {day}") } else { format!("{month} {day}, {year}") }
}
