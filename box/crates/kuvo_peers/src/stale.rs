//! The one quiet line a page says while it shows another computer's data that computer isn't
//! answering for (#994): known offline, still updating, or a refresh that failed; and the empty
//! state of a page with nothing kept yet. Every word is this box's: a client keeps the last data
//! it read, says what it saw (`seen`) and when that data is from (`since`), and draws the answer.
//!
//! The box knows more than the client: whether the computer is away. A computer this box knows is
//! away is offline whatever the client saw, and only then are its changes off (`writes: false`).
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
    /// Nothing says it's away: connected, or being reached.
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
        Known::Answering => None,
    };
    let mut line = json!({"computer": asked.key, "name": name});
    match (away, asked.seen) {
        (_, Seen::Never) => {
            line["state"] = json!("unreached");
            line["words"] = json!(format!("Can’t reach {name} yet"));
            line["title"] = json!(format!("Can’t reach {name} yet"));
            line["detail"] = json!("Make sure it’s online, then try again.");
            line["writes"] = json!(away.is_none());
        }
        (Some(away), _) => {
            let words: Vec<String> = [Some(format!("{name} is {away}")), from, Some(format!("changes aren’t available while it’s {away}"))].into_iter().flatten().collect();
            line["state"] = json!("offline");
            line["words"] = json!(words.join(" · "));
            // (On a row that already names it and changes nothing: "Offline · data from 09:53".)
            let short: Vec<String> = [Some(capital(away)), asked.since.map(|since| format!("data from {}", when(since, asked.now, asked.zone)))].into_iter().flatten().collect();
            line["short"] = json!(short.join(" · "));
            line["writes"] = json!(false);
        }
        (None, Seen::Slow) => {
            line["state"] = json!("updating");
            line["words"] = json!(format!("Updating from {name}…"));
            line["writes"] = json!(true);
        }
        (None, Seen::Failed) => {
            let words: Vec<String> = [Some(format!("Couldn’t refresh from {name}")), from].into_iter().flatten().collect();
            line["state"] = json!("failed");
            line["words"] = json!(words.join(" · "));
            line["writes"] = json!(true);
        }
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
        line(&Asked { key: "k", name: "studio-mini", seen, known, since, tried, now: NOW, zone: &zone() })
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
