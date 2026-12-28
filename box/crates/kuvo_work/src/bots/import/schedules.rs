//! Resolve a source schedule on the bot's clock and compare it with the last import.
use super::{BotPlan, Bots, Content, Link, State, Wake, text_digest};
use jiff::{Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The same clock that zone_files writes when the bot is created or updated.
pub(super) fn zone(bots: &Bots) -> TimeZone {
    let files = bots.zone_files();
    let Some(name) = files.timezone else {
        return TimeZone::system();
    };
    TimeZone::get(&name)
        .ok()
        .or_else(|| TimeZone::tzif(&name, files.zoneinfo.as_deref()?).ok())
        .unwrap_or(TimeZone::UTC)
}

/// A recurring local time needs a lasting conversion, not just today's offset.
/// The only schedules that can cross midnight are daily and single-day weekly.
pub(super) fn local_time(every: &str, seconds: i64, name: &str, here: &TimeZone) -> Option<String> {
    if name.is_empty() || (seconds > 0 && !every.ends_with('d')) {
        return Some(every.to_owned());
    }
    let there = TimeZone::get(name).ok()?;
    if there.is_unknown() || here.is_unknown() {
        return None;
    }
    if there == *here {
        return Some(every.to_owned());
    }
    let now = Timestamp::now();
    if there.following(now).next().is_some() || here.following(now).next().is_some() {
        return None;
    }
    let shift = here.to_offset(now).seconds() - there.to_offset(now).seconds();
    if seconds != 0 {
        // A stepped cron must still fall on a boundary of the same interval.
        return (seconds > 0 || i64::from(shift) % seconds == 0).then(|| every.to_owned());
    }
    if shift % 60 != 0 {
        return None;
    }
    let (period, at) = every.split_once('@')?;
    let (day, hhmm) = at.split_at_checked(at.len().checked_sub(4)?)?;
    let minute = hhmm[..2].parse::<i32>().ok()? * 60 + hhmm[2..].parse::<i32>().ok()? + shift / 60;
    let days = minute.div_euclid(1440);
    let time = minute.rem_euclid(1440);
    let day = match period {
        "weekdays" if days != 0 => return None,
        "1w" => {
            let names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            let index = names.iter().position(|d| *d == day)? as i32;
            names[(index + days).rem_euclid(7) as usize]
        }
        _ => "",
    };
    Some(format!("{period}@{day}{:02}{:02}", time / 60, time % 60))
}

#[derive(Clone)]
pub(super) struct Routine {
    pub key: String,
    pub every: String,
    pub seconds: i64,
    pub note: String,
    pub letters: Option<String>,
    pub converted_for: Option<TimeZone>,
}

/// Imported intent and the wake-up it produced can differ: a day interval
/// acquires a clock time at import, and cron steps acquire a first due date.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Stamp {
    key: String,
    source: String,
    saved: String,
}

fn saved(wake: &Wake) -> String {
    // Its due date and name advance each time it runs.
    text_digest(&serde_json::to_string(&(&wake.repeat, &wake.note, &wake.summary)).expect("JSON"))
}

impl Routine {
    fn source(&self) -> String {
        text_digest(&serde_json::to_string(&(&self.every, self.seconds, &self.note)).expect("JSON"))
    }

    pub fn stamp(&self, wake: &Wake) -> Stamp {
        Stamp {
            key: self.key.clone(),
            source: self.source(),
            saved: saved(wake),
        }
    }

    fn matches_older(&self, wake: &Wake) -> bool {
        let repeat = wake.repeat.as_deref().unwrap_or_default();
        let every = if self.seconds > 0 {
            repeat.split('@').next().unwrap_or_default()
        } else {
            repeat
        };
        wake.note == self.note && self.every == every
    }
}

#[derive(Clone, Default)]
pub(super) struct Changes {
    seen: BTreeMap<String, String>,
    keep: BTreeMap<String, Option<Stamp>>,
    pub review_time: bool,
}

fn snapshot(wakes: &[Wake], link: &Link) -> BTreeMap<String, String> {
    wakes
        .iter()
        .filter(|w| link.wakes.contains(&w.letters))
        .map(|w| (w.letters.clone(), saved(w)))
        .collect()
}

/// Match each imported wake at most once. Match unchanged routines first so
/// identically named routines at different times can be listed in any order.
pub(super) fn compare(bot: &mut BotPlan, link: &Link, wakes: &[Wake]) {
    let changes = &mut bot.wake_changes;
    changes.seen = snapshot(wakes, link);
    let mut available: Vec<_> = wakes
        .iter()
        .filter(|w| changes.seen.contains_key(&w.letters))
        .collect();
    for same_only in [true, false] {
        for item in &mut bot.items {
            let Content::Wake(routine) = &mut item.content else {
                continue;
            };
            if routine.letters.is_some() {
                continue;
            }
            let source = routine.source();
            let Some(index) = available.iter().position(|w| {
                if let Some(stamp) = link.wake_stamps.get(&w.letters) {
                    stamp.key == routine.key && (!same_only || stamp.source == source)
                } else if same_only {
                    routine.matches_older(w)
                } else {
                    w.note == routine.note
                }
            }) else {
                continue;
            };
            let wake = available.remove(index);
            routine.letters = Some(wake.letters.clone());
            let stamp = link.wake_stamps.get(&wake.letters);
            if same_only {
                item.have = true;
            } else if stamp.is_none() {
                // Before receipts we cannot tell which side changed the time.
                // Leave the bot unchecked and say what choosing it replaces.
                changes.review_time = true;
                item.reason = "Updating replaces the schedule in Kuvo.".into();
                continue;
            } else if stamp.is_some_and(|s| s.saved != changes.seen[&wake.letters]) {
                item.state = State::Skipped;
                item.reason = "This wake-up differs in Kuvo. Your version stays as it is.".into();
            } else {
                continue;
            }
            // An exact older match gives us a baseline without moving the wake.
            let kept = stamp.cloned().unwrap_or_else(|| routine.stamp(wake));
            changes.keep.insert(wake.letters.clone(), Some(kept));
        }
    }
    // A locally edited wake is still the person's if the export dropped it.
    for w in available {
        if link
            .wake_stamps
            .get(&w.letters)
            .is_none_or(|stamp| stamp.saved != changes.seen[&w.letters])
        {
            changes
                .keep
                .insert(w.letters.clone(), link.wake_stamps.get(&w.letters).cloned());
        }
    }
}

impl Changes {
    /// Recheck under the wake writer's lock. Never replace an edit made since preview.
    pub fn replacements(
        &self,
        old: &Link,
        wakes: &[Wake],
        next: &mut Link,
    ) -> Result<Vec<String>, String> {
        if snapshot(wakes, old) != self.seen {
            return Err("The bot’s wake-ups changed. Preview it again.".into());
        }
        for (letters, stamp) in &self.keep {
            next.wakes.push(letters.clone());
            if let Some(stamp) = stamp {
                next.wake_stamps.insert(letters.clone(), stamp.clone());
            }
        }
        Ok(self
            .seen
            .keys()
            .filter(|id| !self.keep.contains_key(*id))
            .cloned()
            .collect())
    }
}
