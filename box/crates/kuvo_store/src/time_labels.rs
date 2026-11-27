//! The same local date words for conversation usage limits.
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;
use std::path::Path;

pub fn display_zone(home: &Path) -> TimeZone {
    // Setup writes its accepted zone here, for both standalone and member computers.
    let accepted = std::fs::read_to_string(home.join("wakes/timezone")).ok();
    let local = std::fs::read(home.join("box/time-zone.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value["zone"].as_str().map(str::to_owned));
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
    let now = Timestamp::now().to_zoned(zone.clone());
    let at = at.to_zoned(zone);
    let format = if now.date() == at.date() {
        "%-I:%M %p"
    } else {
        "%b %-d, %-I:%M %p"
    };
    Some(at.strftime(format).to_string())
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
#[cfg(test)]
mod tests {
    use super::resets_in;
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
