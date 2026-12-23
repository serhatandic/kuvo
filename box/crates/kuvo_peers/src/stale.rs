//! The one quiet line a page says while it shows another computer's data that computer isn't
//! answering for (#994): known offline, still updating, or a refresh that failed; and the empty
//! state of a page with nothing kept yet. Every word is this box's: a client keeps the last data
//! it read, says what it saw (`seen`) and when that data is from (`since`), and draws the answer.
//!
//! Only a connected computer allows changes. While connecting, the client can still report
//! a slow or failed refresh without claiming the computer is offline.
//! Times are said on the client's clock (`zone`), with the day where it isn't today.

use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};

/// What the client saw as it read the computer's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// A refresh failed; the page shows what was read before.
    Failed,
    /// A refresh is still on its way (past about 1.5 s); the page shows what was read before.
    Slow,
    /// Nothing was ever read from it.
    Never,
}

impl Seen {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "failed" => Some(Self::Failed),
            "slow" => Some(Self::Slow),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

/// What this box knows of the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    /// It's away (not heard from for a while).
    Offline,
    /// It's a sandbox that sleeps until it's opened or sent work.
    Asleep,
    /// Waiting for a first answer or trying again after it went away.
    Connecting,
    /// This computer has answered.
    Answering,
}

/// One computer's line, as asked.
pub struct Asked<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub seen: Seen,
    pub known: Known,
    /// When the data shown is from (Unix ms); none where the client didn't say.
    pub since: Option<i64>,
    /// When this box last heard from it (Unix ms).
    pub heard: Option<i64>,
    /// Messages kept here until it answers.
    pub waiting: usize,
    /// Try Again was just pressed and failed again.
    pub tried: bool,
    pub now: i64,
    pub zone: &'a TimeZone,
}

/// The line, as `kuvo/computers/stale` answers it for one computer.
pub fn line(asked: &Asked<'_>) -> Value {
    let name = asked.name;
    let from = asked.since.map(|since| format!("showing data from {}", when(since, asked.now, asked.zone)));
    let away = match asked.known {
        Known::Offline => Some("offline"),
        Known::Asleep => Some("asleep"),
        Known::Connecting | Known::Answering => None,
    };
    let mut line = json!({
        "computer": asked.key,
        "name": name,
        "writes": asked.known == Known::Answering,
    });
    match (away, asked.seen) {
        (_, Seen::Never) => {
            line["state"] = json!("unreached");
            line["words"] = json!(format!("Can’t reach {name} yet"));
            line["title"] = json!(format!("Can’t reach {name} yet"));
            line["detail"] = json!("Make sure it’s online, then try again.");
        }
        (Some(away), _) => {
            let words: Vec<String> = [Some(format!("{name} is {away}")), from, Some(format!("changes aren’t available while it’s {away}"))].into_iter().flatten().collect();
            line["state"] = json!("offline");
            line["words"] = json!(words.join(" · "));
            // (On a row that already names it and changes nothing: "Offline · data from 09:53".)
            let short: Vec<String> = [Some(capital(away)), asked.since.map(|since| format!("data from {}", when(since, asked.now, asked.zone)))].into_iter().flatten().collect();
            line["short"] = json!(short.join(" · "));
        }
        (None, Seen::Slow) => {
            line["state"] = json!("updating");
            line["words"] = json!(format!("Updating from {name}…"));
        }
        (None, Seen::Failed) => {
            let words: Vec<String> = [Some(format!("Couldn’t refresh from {name}")), from].into_iter().flatten().collect();
            line["state"] = json!("failed");
            line["words"] = json!(words.join(" · "));
        }
    }
    if away.is_some() {
        line["away"] = own_page(asked);
    }
    // (Updating needs no button: it's under way.)
    if line["state"] != "updating" {
        line["retry"] = json!("Try Again");
        line["retrying"] = json!("Refreshing…");
        if asked.tried {
            line["tried"] = json!("Tried just now");
        }
    }
    line
}

/// How far apart the last word from a computer and what's shown of it may be and still be one moment.
const THEN_MS: i64 = 10 * 60_000;

/// How the computer's own page says that it's away: since when, how old what's shown is, and what to
/// check. A sandbox that sleeps wakes by itself: nothing to check there.
fn own_page(asked: &Asked<'_>) -> Value {
    let state = if asked.known == Known::Asleep { "Asleep" } else { "Not answering" };
    let since = asked.heard.or(asked.since).map(|at| format!(" since {}", when(at, asked.now, asked.zone))).unwrap_or_default();
    let was = match (asked.since, asked.heard) {
        _ if asked.seen == Seen::Never => "",
        (Some(shown), Some(heard)) if heard - shown > THEN_MS => &format!(" This is how it was {}.", at(shown, asked.now, asked.zone)),
        (None, None) => " This is how it was last.",
        _ => " This is how it was then.",
    };
    let mut page = json!({ "line": format!("{state}{since}.{was}") });
    if asked.known != Known::Asleep {
        let words = match asked.waiting {
            0 => "Kuvo keeps trying.".to_owned(),
            1 => "Kuvo keeps trying, and 1 message waits for it.".to_owned(),
            waiting => format!("Kuvo keeps trying, and {waiting} messages wait for it."),
        };
        page["check"] = json!({ "title": format!("Check that {} is on and online", asked.name), "words": words, "retry": "Try Now" });
    }
    page
}

/// [`when`], as the moment something was so: "at 21:40", "yesterday at 21:40", "on Dec 3".
fn at(at: i64, now: i64, zone: &TimeZone) -> String {
    let said = when(at, now, zone);
    if said.starts_with("yesterday") {
        said
    } else if said.starts_with(|first: char| first.is_ascii_digit()) {
        format!("at {said}")
    } else {
        format!("on {said}")
    }
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// When something is from, on the zone's clock: "21:40" today, "yesterday at 21:40", "Dec 3" this
/// year, "Dec 3, 2025" before. (A time ahead of now, a clock that's off, is said as today's.)
pub fn when(at: i64, now: i64, zone: &TimeZone) -> String {
    let (Ok(at), Ok(now)) = (Timestamp::from_millisecond(at), Timestamp::from_millisecond(now)) else {
        return String::new();
    };
    let (at, now) = (at.to_zoned(zone.clone()), now.to_zoned(zone.clone()));
    let (day, today) = (at.date(), now.date());
    let clock = at.strftime("%H:%M").to_string();
    if day >= today {
        clock
    } else if today.yesterday().is_ok_and(|yesterday| yesterday == day) {
        format!("yesterday at {clock}")
    } else if day.year() == today.year() {
        at.strftime("%b %-d").to_string()
    } else {
        at.strftime("%b %-d, %Y").to_string()
    }
}

/// The zone a client named (an IANA name), else this computer's own clock's.
pub fn zone_named(name: Option<&str>) -> TimeZone {
    name.and_then(|name| jiff::tz::db().get(name).ok()).unwrap_or_else(TimeZone::system)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-06 12:00 in Istanbul (UTC+3).
    const NOW: i64 = 1_796_547_600_000;
    const HOUR: i64 = 3_600_000;

    fn zone() -> TimeZone {
        jiff::tz::db().get("Europe/Istanbul").expect("a zone")
    }

    fn asked(seen: Seen, known: Known, since: Option<i64>, tried: bool) -> Value {
        line(&Asked { key: "k", name: "studio-mini", seen, known, since, heard: None, waiting: 0, tried, now: NOW, zone: &zone() })
    }

    #[test]
    fn its_own_page_says_since_when_how_old_what_it_shows_is_and_what_to_check() {
        let page = |seen, known, since: Option<i64>, heard: Option<i64>, waiting| {
            line(&Asked { key: "k", name: "studio-mini", seen, known, since, heard, waiting, tried: false, now: NOW, zone: &zone() })["away"].clone()
        };
        let (at_ten, evening) = (NOW - 2 * HOUR, NOW - 14 * HOUR - 20 * 60_000);
        let away = page(Seen::Failed, Known::Offline, Some(at_ten - 60_000), Some(at_ten), 0);
        assert_eq!(away["line"], "Not answering since 10:00. This is how it was then.");
        assert_eq!(away["check"], json!({"title": "Check that studio-mini is on and online", "words": "Kuvo keeps trying.", "retry": "Try Now"}));

        // What's shown was read long before it went away.
        assert_eq!(page(Seen::Failed, Known::Offline, Some(evening), Some(at_ten), 0)["line"], "Not answering since 10:00. This is how it was yesterday at 21:40.");
        assert_eq!(page(Seen::Failed, Known::Offline, Some(NOW - 72 * HOUR), Some(at_ten), 0)["line"], "Not answering since 10:00. This is how it was on Dec 3.");
        assert_eq!(page(Seen::Failed, Known::Offline, Some(NOW - 5 * HOUR), Some(at_ten), 0)["line"], "Not answering since 10:00. This is how it was at 07:00.");
        // Nothing of it was ever read, or no time is known.
        assert_eq!(page(Seen::Never, Known::Offline, None, Some(at_ten), 0)["line"], "Not answering since 10:00.");
        assert_eq!(page(Seen::Failed, Known::Offline, None, None, 0)["line"], "Not answering. This is how it was last.");

        assert_eq!(page(Seen::Failed, Known::Offline, None, None, 1)["check"]["words"], "Kuvo keeps trying, and 1 message waits for it.");
        assert_eq!(page(Seen::Failed, Known::Offline, None, None, 3)["check"]["words"], "Kuvo keeps trying, and 3 messages wait for it.");
        let asleep = page(Seen::Failed, Known::Asleep, None, Some(at_ten), 3);
        assert_eq!(asleep, json!({"line": "Asleep since 10:00. This is how it was then."}), "nothing is wrong with it");
        // One that answers, or is only being reached, isn't said to be away.
        assert_eq!(page(Seen::Failed, Known::Answering, None, None, 0), Value::Null);
        assert_eq!(page(Seen::Slow, Known::Connecting, None, None, 0), Value::Null);
    }

    #[test]
    fn times_say_the_day_where_it_isnt_today() {
        let zone = zone();
        assert_eq!(when(NOW - 2 * HOUR, NOW, &zone), "10:00");
        // 21:40 the evening before.
        assert_eq!(when(NOW - 14 * HOUR - 20 * 60_000, NOW, &zone), "yesterday at 21:40");
        assert_eq!(when(NOW - 3 * 24 * HOUR, NOW, &zone), "Dec 3");
        assert_eq!(when(NOW - 365 * 24 * HOUR, NOW, &zone), "Dec 6, 2025");
        assert_eq!(when(NOW + HOUR, NOW, &zone), "13:00", "a clock that's ahead is today's");
    }

    #[test]
    fn a_computer_known_away_is_offline_whatever_the_client_saw_and_its_changes_are_off() {
        let since = Some(NOW - 14 * HOUR - 20 * 60_000);
        for seen in [Seen::Failed, Seen::Slow] {
            let line = asked(seen, Known::Offline, since, false);
            assert_eq!(line["state"], "offline");
            assert_eq!(line["words"], "studio-mini is offline · showing data from yesterday at 21:40 · changes aren’t available while it’s offline");
            assert_eq!(line["short"], "Offline · data from yesterday at 21:40");
            assert_eq!(line["writes"], false);
            assert_eq!((line["retry"].as_str(), line["retrying"].as_str()), (Some("Try Again"), Some("Refreshing…")));
        }
        assert_eq!(asked(Seen::Failed, Known::Asleep, None, false)["words"], "studio-mini is asleep · changes aren’t available while it’s asleep");
    }

    #[test]
    fn slow_is_neutral_and_failed_keeps_changes_on() {
        let line = asked(Seen::Slow, Known::Answering, Some(NOW - HOUR), false);
        assert_eq!((line["state"].as_str(), line["words"].as_str(), line["writes"].as_bool()), (Some("updating"), Some("Updating from studio-mini…"), Some(true)));
        assert!(line.get("retry").is_none());
        let line = asked(Seen::Failed, Known::Answering, Some(NOW - 2 * HOUR - 20 * 60_000), true);
        assert_eq!(line["words"], "Couldn’t refresh from studio-mini · showing data from 09:40");
        assert_eq!((line["writes"].as_bool(), line["tried"].as_str()), (Some(true), Some("Tried just now")));
    }

    #[test]
    fn nothing_ever_read_is_an_empty_state_with_try_again() {
        let line = asked(Seen::Never, Known::Offline, None, false);
        assert_eq!((line["state"].as_str(), line["title"].as_str(), line["detail"].as_str()), (Some("unreached"), Some("Can’t reach studio-mini yet"), Some("Make sure it’s online, then try again.")));
        assert_eq!(line["retry"], "Try Again");
    }
}
