//! Meetings use the same calendar arithmetic as wake-ups, with their time-of-day
//! and weekday kept in the group record rather than a wake-up's filename.
use super::store::Meeting;
use crate::wakes::clock;
use jiff::{Timestamp, tz::TimeZone};
use serde::Deserialize;

const TOPIC: &str = "Our regular meeting: where things stand, and what's next.";
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Clone, Debug, Deserialize)]
pub struct Plan {
    pub next: f64,
    pub every: Option<String>,
    pub topic: Option<String>,
}

fn valid_repeat(every: &str) -> bool {
    if every == "weekdays" {
        return true;
    }
    let Some((digits, unit)) = every.split_at_checked(every.len().saturating_sub(1)) else {
        return false;
    };
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(count) = digits.parse::<u32>() else {
        return false;
    };
    match unit {
        "m" => (5..=525_600).contains(&count),
        "h" => (1..=8760).contains(&count),
        "d" => (1..=366).contains(&count),
        "w" => (1..=52).contains(&count),
        _ => false,
    }
}

fn calendar(every: &str) -> bool {
    every == "weekdays" || every.ends_with('d') || every.ends_with('w')
}

fn stamp(seconds: i64) -> Result<String, String> {
    Timestamp::from_second(seconds)
        .map(|t| t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
        .map_err(|_| "That isn't a meeting.".into())
}

pub fn next(
    zone: &TimeZone,
    due: i64,
    every: &str,
    now: i64,
    at: Option<u16>,
    weekday: Option<u8>,
) -> Option<i64> {
    if !valid_repeat(every)
        || at.is_some_and(|at| at >= 1440)
        || weekday.is_some_and(|day| !(1..=7).contains(&day))
    {
        return None;
    }
    if !calendar(every) {
        return Some(clock::next(zone, due, every, now));
    }
    let local = Timestamp::from_second(due).ok()?.to_zoned(zone.clone());
    let at = at.unwrap_or(local.hour() as u16 * 60 + local.minute() as u16);
    let day = if every.ends_with('w') {
        weekday.map(|day| DAYS[usize::from(day - 1)]).unwrap_or("")
    } else {
        ""
    };
    let repeat = format!("{every}@{day}{:02}{:02}", at / 60, at % 60);
    Some(clock::next(zone, due, &repeat, now))
}

/// The next round of a meeting that just happened. A late calendar meeting
/// doesn't immediately run again within three hours of its catch-up.
pub fn after_meeting(meeting: &Meeting, zone: &TimeZone, now: i64) -> Option<Meeting> {
    let due = meeting.next.parse::<Timestamp>().ok()?.as_second();
    let every = meeting
        .every
        .as_deref()
        .filter(|every| valid_repeat(every))?;
    let local = Timestamp::from_second(due).ok()?.to_zoned(zone.clone());
    let at = calendar(every).then(|| {
        meeting
            .at
            .unwrap_or(local.hour() as u16 * 60 + local.minute() as u16)
    });
    let weekday = every.ends_with('w').then(|| {
        meeting
            .weekday
            .unwrap_or(local.weekday().to_sunday_one_offset() as u8)
    });
    let mut next = next(zone, due, every, now, at, weekday)?;
    if due < now - 300 && calendar(every) && next - now < 10800 {
        next = self::next(zone, next, every, next, at, weekday)?;
    }
    Some(Meeting {
        next: stamp(next).ok()?,
        every: meeting.every.clone(),
        topic: meeting.topic.clone(),
        at,
        weekday,
    })
}

pub fn plan(
    plan: Plan,
    before: Option<&Meeting>,
    zone: &TimeZone,
    now: i64,
) -> Result<Meeting, String> {
    if !plan.next.is_finite() {
        return Err("That isn't a meeting.".into());
    }
    let time = (plan.next / 60.0).floor() * 60.0;
    let time = time as i64;
    let local = Timestamp::from_second(time)
        .map_err(|_| "That isn't a meeting.")?
        .to_zoned(zone.clone());
    let every = plan.every.as_deref();
    if let Some(every) = every.filter(|every| !valid_repeat(every)) {
        return Err(format!(
            "“{every}” isn't how often a meeting can come back."
        ));
    }
    let kept = before.filter(|before| {
        before
            .next
            .parse::<Timestamp>()
            .is_ok_and(|stamp| stamp.as_second() == time)
            && before.every == plan.every
    });
    let at = every.filter(|e| calendar(e)).map(|_| {
        kept.and_then(|m| m.at)
            .unwrap_or(local.hour() as u16 * 60 + local.minute() as u16)
    });
    let weekday = every.filter(|e| e.ends_with('w')).map(|_| {
        kept.and_then(|m| m.weekday)
            .unwrap_or(local.weekday().to_sunday_one_offset() as u8)
    });
    let mut when = time;
    if let Some(every) = every.filter(|_| when <= now) {
        when = next(zone, time, every, now, at, weekday).ok_or("That isn't a meeting.")?;
    }
    if every == Some("weekdays") {
        when = clock::next_weekday(zone, when);
    }
    if when <= now {
        return Err("That time has passed. Pick one to come.".into());
    }
    let topic = plan
        .topic
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(TOPIC)
        .to_owned();
    Ok(Meeting {
        next: stamp(when)?,
        every: plan.every,
        topic,
        at,
        weekday,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn existing_meeting_vectors() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../../test/agents/groups-rules.json"))
                .unwrap();
        for vector in vectors["planMeeting"].as_array().unwrap() {
            let zone = TimeZone::get(vector["zone"].as_str().unwrap()).unwrap();
            let p = serde_json::from_value(vector.clone()).unwrap();
            let mut raw = vector["before"].clone();
            if raw.is_object() {
                raw["topic"] = json!("");
            }
            let before = serde_json::from_value::<Option<Meeting>>(raw).unwrap();
            let found = plan(p, before.as_ref(), &zone, vector["now"].as_i64().unwrap())
                .map(|meeting| {
                    let mut value = serde_json::to_value(&meeting).unwrap();
                    value["next"] = json!(meeting.next.parse::<Timestamp>().unwrap().as_second());
                    value
                })
                .unwrap_or(Value::Null);
            assert_eq!(found, vector["meeting"], "{vector}");
        }
        let vectors: Value =
            serde_json::from_str(include_str!("../../../../test/agents/box-vectors.json")).unwrap();
        for vector in vectors["next"].as_array().unwrap() {
            let zone = TimeZone::get(vector["zone"].as_str().unwrap()).unwrap();
            let found = next(
                &zone,
                vector["due"].as_i64().unwrap(),
                vector["every"].as_str().unwrap(),
                vector["now"].as_i64().unwrap(),
                vector["at"].as_u64().map(|n| n as u16),
                vector["weekday"].as_u64().map(|n| n as u8),
            );
            assert_eq!(found, vector["next"].as_i64(), "{vector}");
        }
    }
}
