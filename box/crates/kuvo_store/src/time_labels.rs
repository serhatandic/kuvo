//! The same local date words for conversation usage limits.
use jiff::{Span, Timestamp, civil::Date, tz::TimeZone};
use kuvo_protocol::display_words::TimeWords;
use serde_json::Value;
use std::path::Path;

pub fn display_zone(home: &Path) -> TimeZone {
    // Setup writes its accepted zone here, for both standalone and member computers.
    let accepted = std::fs::read_to_string(home.join("wakes/timezone")).ok();
    let local = std::fs::read(home.join("box/time-zone.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value["zone"].as_str().map(str::to_owned));
    // COMPAT(2027-03-11): Read the launch environment as a fallback until all supported
    // installations have the accepted zone.
    let given = std::env::var("KUVO_TZ").ok();
    [accepted, local, given]
        .into_iter()
        .flatten()
        .find_map(|name| TimeZone::get(name.trim()).ok())
        .unwrap_or_else(TimeZone::system)
}

/// When a limit resets (ms), in your time zone: "4:30 PM", or "Oct 21, 9:00 AM" when it isn't today.
pub fn reset_time(home: &Path, at: u64) -> Option<String> {
    let at = Timestamp::from_millisecond(i64::try_from(at).ok()?).ok()?;
    let zone = display_zone(home);
    // Calendar labels use the current date in the selected time zone.
    let now = Timestamp::now().to_zoned(zone.clone());
    let at = at.to_zoned(zone);
    let format = if now.date() == at.date() {
        "%-I:%M %p"
    } else {
        "%b %-d, %-I:%M %p"
    };
    Some(at.strftime(format).to_string())
}

/// A moment on a usage card (Unix ms), in your time zone: its time today ("17:45"), with its
/// weekday within the week ahead ("Thu 09:00"), else its date ("Nov 30, 09:00").
pub fn card_moment(at: u64, now: u64, zone: &TimeZone) -> Option<TimeWords> {
    day_words(at, now, zone, |at, today| {
        let clock = at.strftime("%H:%M");
        let ahead = at.date().since(today).map_or(0, |span| span.get_days());
        match ahead {
            0 => clock.to_string(),
            1..7 => format!("{} {clock}", at.strftime("%a")),
            _ => format!("{}, {clock}", date_words(at.date(), today)),
        }
    })
}

/// A day on a usage card (Unix ms), in your time zone: "Nov 30", with its year in another year
/// ("Jan 2, 2027").
pub fn card_date(at: u64, now: u64, zone: &TimeZone) -> Option<TimeWords> {
    day_words(at, now, zone, |at, today| date_words(at.date(), today))
}

fn date_words(at: Date, today: Date) -> String {
    let format = if at.year() == today.year() { "%b %-d" } else { "%b %-d, %Y" };
    at.strftime(format).to_string()
}

/// Words that go by the day it is, and the start of the first day they read otherwise.
fn day_words(
    at: u64,
    now: u64,
    zone: &TimeZone,
    words: impl Fn(&jiff::Zoned, Date) -> String,
) -> Option<TimeWords> {
    let zoned = |ms: u64| {
        let at = Timestamp::from_millisecond(i64::try_from(ms).ok()?).ok()?;
        Some(at.to_zoned(zone.clone()))
    };
    let at = zoned(at)?;
    let today = zoned(now)?.date();
    let said = words(&at, today);
    let day = at.date();
    // The only days these words turn on: the week ahead of it, its own, the one after, and the
    // start and end of its year.
    let mut turns = [
        day.checked_sub(Span::new().days(6)).ok(),
        Some(day),
        day.checked_add(Span::new().days(1)).ok(),
        Date::new(day.year(), 1, 1).ok(),
        day.year().checked_add(1).and_then(|year| Date::new(year, 1, 1).ok()),
    ];
    turns.sort();
    let changes_at = turns
        .into_iter()
        .flatten()
        .find(|turn| *turn > today && words(&at, *turn) != said)
        .and_then(|turn| turn.to_zoned(zone.clone()).ok())
        .map(|turn| turn.timestamp().as_millisecond());
    Some(TimeWords { short: said.clone(), words: said, changes_at })
}

/// When a limit's words say it resets ("try again in 3h 20m").
pub fn resets_in(message: &str, at: u64) -> Option<u64> {
    static RESET: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:resets?|try again|available again)\s+in\s+((?:\d+(?:\.\d+)?\s*(?:days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)(?:[\s,]*(?:and\s+)?|$))+)(?:\b|$)").unwrap()
    });
    static UNIT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*([dhms])").unwrap());
    let reset = RESET.captures(message)?;
    let total = UNIT
        .captures_iter(&reset[1])
        .filter_map(|part| {
            let number = part[1].parse::<f64>().ok()?;
            let unit = match part[2].to_ascii_lowercase().as_str() {
                "d" => 86_400_000.,
                "h" => 3_600_000.,
                "m" => 60_000.,
                _ => 1_000.,
            };
            Some(number * unit)
        })
        .sum::<f64>();
    (total > 0.).then(|| at.saturating_add(total.min(31. * 86_400_000.) as u64))
}
/// Claude's human-readable plan stop can be the only place it says the reset time.
/// If it names a zone, use it; otherwise the CLI ran in the computer's zone.
pub fn printed_claude_reset(message: &str, at: u64, fallback: TimeZone) -> Option<u64> {
    static RESET: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^you've hit your (5-hour )?limit\s*·\s*resets (\d{1,2})(?::(\d{2}))?([ap]m)(?:\s*\(([^)]+)\))?\s*$").unwrap()
    });
    let parts = RESET.captures(message.trim())?;
    let hour: i8 = parts[2].parse().ok()?;
    if !(1..=12).contains(&hour) {
        return None;
    }
    let hour = hour % 12
        + if parts[4].eq_ignore_ascii_case("pm") {
            12
        } else {
            0
        };
    let minute: i8 = parts
        .get(3)
        .map_or(Some(0), |part| part.as_str().parse().ok())?;
    if !(0..60).contains(&minute) {
        return None;
    }
    let zone = match parts.get(5) {
        Some(zone) => TimeZone::get(zone.as_str()).ok()?,
        None => fallback,
    };
    let now = Timestamp::from_millisecond(i64::try_from(at).ok()?)
        .ok()?
        .to_zoned(zone.clone());
    let today = now
        .date()
        .at(hour, minute, 0, 0)
        .to_zoned(zone.clone())
        .ok()?;
    // The printed time has minute precision. Keep the current minute if we saw
    // the stop just after its boundary instead of extending it to tomorrow.
    let reset = if today.timestamp().as_millisecond().saturating_add(60_000)
        <= now.timestamp().as_millisecond()
    {
        now.date()
            .checked_add(jiff::Span::new().days(1))
            .ok()?
            .at(hour, minute, 0, 0)
            .to_zoned(zone)
            .ok()?
    } else {
        today
    };
    let reset = u64::try_from(reset.timestamp().as_millisecond()).ok()?;
    // A five-hour window cannot next reset more than five hours away.
    if parts.get(1).is_some() && reset.saturating_sub(at) > 5 * 3_600_000 {
        return None;
    }
    Some(reset)
}

#[cfg(test)]
mod tests {
    use super::{card_date, card_moment, printed_claude_reset, resets_in};
    use jiff::{Timestamp, tz::TimeZone};
    #[test]
    fn a_cards_moment_and_day_say_the_day_they_read_otherwise() {
        let zone = TimeZone::get("Europe/Istanbul").unwrap();
        let ms = |s: &str| s.parse::<Timestamp>().unwrap().as_millisecond() as u64;
        let moment = |at: &str, now: &str| {
            let said = card_moment(ms(at), ms(now), &zone).unwrap();
            (said.short, said.changes_at.map(|at| at as u64))
        };
        // 2026-12-12 is a Saturday; Istanbul is three hours ahead of UTC.
        let reset = "2026-12-17T06:00:00Z";
        assert_eq!(moment(reset, "2026-12-10T20:00:00Z"), ("Dec 17, 09:00".into(), Some(ms("2026-12-10T21:00:00Z"))));
        assert_eq!(moment(reset, "2026-12-10T21:00:00Z"), ("Thu 09:00".into(), Some(ms("2026-12-16T21:00:00Z"))));
        assert_eq!(moment(reset, "2026-12-16T21:00:00Z"), ("09:00".into(), Some(ms("2026-12-17T21:00:00Z"))));
        assert_eq!(moment(reset, "2026-12-17T21:00:00Z"), ("Dec 17, 09:00".into(), Some(ms("2026-12-31T21:00:00Z"))));
        // Its day is the one in your time zone, not the one in UTC.
        assert_eq!(moment("2026-12-12T21:30:00Z", "2026-12-12T20:00:00Z").0, "Sun 00:30");

        let date = |at: &str, now: &str| {
            let said = card_date(ms(at), ms(now), &zone).unwrap();
            (said.short, said.changes_at.map(|at| at as u64))
        };
        assert_eq!(date("2026-12-30T09:00:00Z", "2026-12-12T09:00:00Z"), ("Dec 30".into(), Some(ms("2026-12-31T21:00:00Z"))));
        assert_eq!(date("2027-01-02T09:00:00Z", "2026-12-12T09:00:00Z"), ("Jan 2, 2027".into(), Some(ms("2026-12-31T21:00:00Z"))));
        assert_eq!(date("2025-01-02T09:00:00Z", "2026-12-12T09:00:00Z"), ("Jan 2, 2025".into(), None));
    }
    #[test]
    fn limit_reset_claude_clock_time_uses_the_provider_zone_and_stop_time() {
        let stamp = |s: &str| s.parse::<Timestamp>().unwrap().as_millisecond() as u64;
        let utc = TimeZone::UTC;
        let text = "You've hit your 5-hour limit · resets 12pm (Europe/Istanbul)";
        assert_eq!(
            printed_claude_reset(text, stamp("2026-12-02T07:00:00Z"), utc.clone()),
            Some(stamp("2026-12-02T09:00:00Z"))
        );
        assert_eq!(
            printed_claude_reset(text, stamp("2026-12-02T09:00:30Z"), utc.clone()),
            Some(stamp("2026-12-02T09:00:00Z"))
        );
        assert_eq!(
            printed_claude_reset(text, stamp("2026-12-02T10:00:00Z"), utc.clone()),
            None
        );
        assert_eq!(
            printed_claude_reset(
                "You've hit your 5-hour limit · resets 12:99pm (UTC)",
                stamp("2026-12-02T10:00:00Z"),
                utc.clone()
            ),
            None
        );
        assert_eq!(
            printed_claude_reset(
                "You've hit your 5-hour limit · resets 12am (UTC)",
                stamp("2026-12-02T23:00:00Z"),
                utc
            ),
            Some(stamp("2026-12-03T00:00:00Z"))
        );
    }
    #[test]
    fn a_relative_limit_reset_has_one_shared_interpretation() {
        let now = 42_000;
        assert_eq!(
            resets_in("Your limit will reset in 6 days, 19 hours.", now),
            Some(now + 6 * 86_400_000 + 19 * 3_600_000)
        );
        assert_eq!(
            resets_in("try again in 3h 20m", now),
            Some(now + 12_000_000)
        );
        assert_eq!(resets_in("try again in 3h20m", now), Some(now + 12_000_000));
        assert_eq!(
            resets_in("try again in 50 days", now),
            Some(now + 31 * 86_400_000)
        );
        assert_eq!(resets_in("unavailable", now), None);
    }
}
