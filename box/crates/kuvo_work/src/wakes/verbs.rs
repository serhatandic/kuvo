//! What an agent does with its own wake-ups and watches (add, watch, list, cancel), by its tools or
//! by `kuvo-wake`: the checks and the words of both.

use jiff::{Timestamp, civil::DateTime, tz::TimeZone};

use kuvo_store::wakes::Contents;

use super::{Wakes, changes::{Not, Noted}, clock, fire::{now, period}};

/// What's asked.
#[derive(Debug, PartialEq, Eq)]
pub enum Verb {
    Add {
        when: String,
        every: Option<String>,
        summary: Option<String>,
        note: String,
    },
    Watch {
        every: String,
        check: String,
        summary: Option<String>,
        note: String,
    },
    /// Once, when the person is back at one of their computers.
    WhenBack {
        summary: Option<String>,
        note: String,
    },
    List,
    Cancel {
        id: String,
    },
}

/// How canceling and listing are named to the one who asked, to be done the same way.
pub struct Names {
    pub cancel: String,
    pub list: String,
}

impl Names {
    pub fn tools() -> Self {
        Self { cancel: "cancel_wake_up".into(), list: "list_wake_ups".into() }
    }

    /// The command, naming `whose` where it did.
    pub fn command(whose: Option<&str>) -> Self {
        let command = whose.map_or_else(|| "kuvo-wake".to_owned(), |whose| format!("kuvo-wake {whose}"));
        Self { cancel: format!("{command} cancel"), list: format!("{command} list") }
    }

    pub fn none(&self, id: &str) -> String {
        format!("No wake-up \"{id}\". See {}.", self.list)
    }
}

/// A time as it's given (seconds since 1970): +30m, +2h, +1d; a time like
/// 2026-10-16T09:00 on the folder's clock, or with its zone (Z, +03:00, -0500); or seconds.
pub(crate) fn seconds(when: &str, zone: &TimeZone, now: i64) -> Option<i64> {
    if let Some(count) = when.strip_prefix('+') {
        let (count, unit) = count.split_at(count.len().checked_sub(1)?);
        // (No leading zero, as it has always been refused.)
        if count.is_empty()
            || count.starts_with('0')
            || count.len() > 6
            || !count.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let count: i64 = count.parse().ok()?;
        return match unit {
            "m" => Some(now + count * 60),
            "h" => Some(now + count * 3600),
            "d" => Some(now + count * 86400),
            _ => None,
        };
    }
    if !when.is_empty() && when.bytes().all(|b| b.is_ascii_digit()) {
        return when.parse().ok();
    }
    if !when.is_ascii() {
        return None;
    }
    let mut at = when.replacen('T', " ", 1);
    let mut offset: Option<i32> = None;
    let colon = at.contains(':');
    if let Some(rest) = at.strip_suffix('Z') {
        offset = Some(0);
        at = rest.to_owned();
    } else if colon && at.len() > 6 {
        let tail = &at[at.len() - 6..];
        let short = &at[at.len() - 5..];
        let sign = |c: u8| (c == b'+' || c == b'-').then_some(if c == b'-' { -1 } else { 1 });
        let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
        if let Some(sign) = sign(tail.as_bytes()[0])
            .filter(|_| tail.as_bytes()[3] == b':' && digits(&tail[1..3]) && digits(&tail[4..]))
        {
            offset = Some(
                sign * (tail[1..3].parse::<i32>().ok()? * 3600
                    + tail[4..].parse::<i32>().ok()? * 60),
            );
            at.truncate(at.len() - 6);
        } else if let Some(sign) = sign(short.as_bytes()[0]).filter(|_| digits(&short[1..])) {
            offset = Some(
                sign * (short[1..3].parse::<i32>().ok()? * 3600
                    + short[3..].parse::<i32>().ok()? * 60),
            );
            at.truncate(at.len() - 5);
        }
    }
    if at.matches(':').count() == 1 {
        at.push_str(":00");
    }
    // Only "2026-10-16 09:00:00", as every computer's `date` reads it.
    let shape = at.len() == 19
        && at.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b' ',
            13 | 16 => b == b':',
            _ => b.is_ascii_digit(),
        });
    if !shape {
        return None;
    }
    let civil: DateTime = at.replacen(' ', "T", 1).parse().ok()?;
    let stamp = match offset {
        Some(offset) => civil
            .to_zoned(TimeZone::fixed(
                jiff::tz::Offset::from_seconds(offset).ok()?,
            ))
            .ok()?,
        None => civil.to_zoned(zone.clone()).ok()?,
    };
    Some(stamp.timestamp().as_second())
}

/// A time as it's said: "Mon Oct 6, 09:00".
fn readable(zone: &TimeZone, at: i64) -> String {
    Timestamp::from_second(at)
        .map(|stamp| {
            stamp
                .to_zoned(zone.clone())
                .strftime("%a %b %-d, %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// A summary on one line, short: what its card shows.
fn summed(summary: Option<&str>) -> Result<Option<String>, String> {
    let Some(summary) = summary else {
        return Ok(None);
    };
    let line: String = summary
        .chars()
        .map(|c| if "\n\r\t".contains(c) { ' ' } else { c })
        .collect();
    let line = line.trim_matches(' ').to_owned();
    if line.len() > 300 {
        return Err("Keep the summary to one short line: it's what the user sees for it, and you get the whole note.".into());
    }
    Ok(Some(line).filter(|line| !line.is_empty()))
}

/// What a place has waiting, a line each.
fn listed(all: &Contents, zone: &TimeZone) -> String {
    let first_line = |text: &str| text.lines().next().unwrap_or_default().to_owned();
    let wakes = all.wakes.iter().map(|wake| {
        let (id, note) = (&wake.name, first_line(&wake.note));
        let Some(due) = wake.due else { return format!("{id}  once the user is back  {note}") };
        let every = wake.repeat.as_deref().filter(|every| clock::repeats(every.split('@').next().unwrap_or_default()))
            .map(|every| format!(" (every {})", every.split('@').next().unwrap_or_default())).unwrap_or_default();
        format!("{id}  {}{every}  {note}", readable(zone, due))
    });
    let watches = all.watches.iter().map(|watch| {
        let paused = if watch.reading.paused.as_deref() == Some(super::watch_policy::PAUSED) { " (paused by Settings › Permissions)" }
            else if watch.reading.paused.is_some() { " (paused: its check prints something new every run)" } else { "" };
        format!("{}  watch every {}{paused}: {}  ->  {}", watch.letters, watch.every, first_line(&watch.check), first_line(&watch.note))
    });
    let lines: Vec<_> = wakes.chain(watches).collect();
    if lines.is_empty() { "No wake-ups scheduled.".to_owned() } else { lines.join("\n") }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    wake_at: Option<i64>,
    /// The wake-up or watch it set, by its ID, to be canceled if its message is taken back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) set: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel_summary: Option<String>,
    /// The one it canceled, by its letters, to come back if its message is taken back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canceled: Option<String>,
    /// The note it added to one that waits for the person, to go the same way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    noted: Option<String>,
    /// What `bot_change` did, with its Undo, or the bot `bot_propose` suggested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<serde_json::Value>,
}

impl Wakes {
    /// `verb` for the conversation `session` (its bot's, if it's one's): what it says, or why it was
    /// refused.
    pub async fn run_verb(&self, session: &str, verb: Verb, names: &Names, result: &mut WakeResult) -> Result<String, String> {
        self.run_verb_for(session, verb, names, result, None).await
    }

    pub(crate) async fn run_verb_for(&self, session: &str, verb: Verb, names: &Names, result: &mut WakeResult,
        tool: Option<(&str, &tokio_util::sync::CancellationToken)>) -> Result<String, String> {
        // (A conversation with none yet has none.)
        let said = |not: Not| not.words.unwrap_or_else(|| crate::bots::BOT_GONE.to_owned());
        let places = self.places();
        let all = || places.place_of(session).and_then(|place| match place {
            Some(place) => Ok((clock::zone_of(&places.folder(&place)), places.read(|tables| tables.all(&place.id))?.unwrap_or_default())),
            None => Ok((clock::zone_of(&places.home.join("wakes").join(session)), Contents::default())),
        });
        let (zone, all) = all().map_err(|error| format!("Couldn't read wake-ups: {error}"))?;
        match verb {
            Verb::List => Ok(listed(&all, &zone)),
            Verb::Cancel { id } => match self.cancel_own(session, &id).await {
                Ok(Some((letters, summary))) => {
                    let text = format!("Canceled {id} ({summary}).");
                    result.canceled = Some(letters);
                    result.cancel_summary = Some(summary);
                    Ok(text)
                }
                Ok(None) | Err(Not { words: None, .. }) => Err(names.none(&id)),
                Err(not) => Err(said(not)),
            },
            Verb::WhenBack { summary, note } => {
                let summary = summed(summary.as_deref())?;
                if note.is_empty() {
                    return Err("Add a note for yourself: what to do when they're back.".into());
                }
                let (id, noted) = self.add_for_return(session, summary, &note).await.map_err(said)?;
                result.set = (noted == Noted::New).then(|| id.clone());
                Ok(if noted != Noted::New {
                    if let Noted::Added(note) = noted { result.noted = Some(note); }
                    format!("Your note was added to the wake-up you already have for that ({id}).")
                } else {
                    format!("You'll be woken once, when they're back after a real absence ({id}). Cancel it with {}.", names.cancel)
                })
            }
            Verb::Add { when, every, summary, note } => {
                let due = seconds(&when, &zone, now()).ok_or_else(|| {
                    format!("Couldn't read the time \"{when}\". Use +30m, +2h, +1d, or a time like 2026-10-16T09:00.")
                })?;
                let summary = summed(summary.as_deref())?;
                if note.is_empty() {
                    return Err("Add a note for yourself: what to do when you wake up.".into());
                }
                let wake = self.add_wake(session, due, every.as_deref(), summary, &note, || Ok(())).await.map_err(said)?;
                let due = wake.due.unwrap_or(due);
                result.wake_at = due.checked_mul(1000);
                result.set = Some(wake.name.clone());
                let then = every.as_deref()
                    .map(|every| format!(", then every {} until canceled", every.split('@').next().unwrap_or_default()))
                    .unwrap_or_default();
                Ok(format!("Scheduled {} for {}{then}.", wake.name, readable(&zone, due)))
            }
            Verb::Watch { every, check, summary, note } => {
                if period(&every).is_none() {
                    return Err(format!("Couldn't read how often, \"{every}\". Use 5m or more, 2h or 1d."));
                }
                if check.is_empty() {
                    return Err("Give the check: a shell command that prints what you watch, and prints something else when it changes.".into());
                }
                let summary = summed(summary.as_deref())?;
                if note.is_empty() {
                    return Err("Add a note for yourself: what to do when it changes.".into());
                }
                let letters = self.add_watch_for(session, &every, &check, summary, &note, tool).await.map_err(said)?;
                result.set = Some(letters.clone());
                Ok(format!(
                    "Watching ({letters}): every {every} the check runs, without you, and when what it prints changes (not the first time), you wake up with the new output. Cancel it with: {} {letters}",
                    names.cancel
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::Taken, *};

    #[test]
    fn a_time_is_read_as_it_is_given() {
        let zone = TimeZone::get("Europe/Istanbul").unwrap();
        let now = 1_800_000_000;
        assert_eq!(seconds("+30m", &zone, now), Some(now + 1800));
        assert_eq!(seconds("+08h", &zone, now), None);
        assert_eq!(seconds("1700000000", &zone, now), Some(1_700_000_000));
        assert_eq!(seconds("2026-10-16T09:00", &zone, now), Some(1_792_130_400));
        assert_eq!(
            seconds("2026-10-16T09:00Z", &zone, now),
            Some(1_792_141_200)
        );
        assert_eq!(
            seconds("2026-10-16T09:00:00+01:00", &zone, now),
            Some(1_792_137_600)
        );
        assert_eq!(seconds("yesterday-ish", &zone, now), None);
        assert_eq!(readable(&zone, 1_792_130_400), "Fri Oct 16, 09:00");
    }

    fn home() -> (tempfile::TempDir, Wakes) {
        let dir = tempfile::tempdir().unwrap();
        let bot = dir.path().join("bots/bot_a");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::write(bot.join("session"), "ses_a").unwrap();
        std::fs::write(bot.join("timezone"), "Europe/Istanbul").unwrap();
        let engine = kuvo_engine::Engine::new(dir.path().to_owned(), Default::default()).unwrap();
        let wakes = Wakes::new(dir.path(), engine, Taken::No.go_on(dir.path()).unwrap());
        (dir, wakes)
    }

    /// What each says (ids aside), named as the one who asked names it.
    #[tokio::test]
    async fn each_verb_says_what_it_did_and_why_not() {
        let (_home, wakes) = home();
        let ids = regex::Regex::new(r"(?m)([0-9]{10}-|\(|cancel |^)[A-Za-z0-9]{6}\b( for|\)|$|-|  )").unwrap();
        let said = async |names: &Names, verb: Verb| {
            let said = wakes.run_verb("ses_a", verb, names, &mut WakeResult::default()).await;
            let plain = |text: String| ids.replace_all(&text, "${1}ID$2").replace(|c: char| c == '\n', " | ");
            said.map(plain).map_err(plain)
        };
        let add = |when: &str, every: Option<&str>, note: &str| Verb::Add {
            when: when.into(), every: every.map(Into::into), summary: Some("CI".into()), note: note.into(),
        };
        let watch = |every: &str, check: &str| Verb::Watch {
            every: every.into(), check: check.into(), summary: None, note: "Say what changed.".into(),
        };
        let (typed, tools) = (Names::command(None), Names::tools());
        for (verb, expected) in [
            (add("2030-01-07T09:00", None, "Check CI."), Ok("1893996000-ID for Mon Jan 7, 09:00.")),
            // (A Saturday's on weekdays is Monday's.)
            (add("2030-01-12T11:00", Some("weekdays"), "Weekdays."), Ok("1894608000-ID-weekdays@1100 for Mon Jan 14, 11:00, then every weekdays until canceled.")),
            (add("+0h", None, "Soon."), Err("Couldn't read the time \"+0h\". Use +30m, +2h, +1d, or a time like 2026-10-16T09:00.")),
            (add("+2h", Some("3x"), "Odd."), Err("Couldn't read the repeat \"3x\". Use 30m, 2h, 1d, 1w (at least 5m), or weekdays.")),
            (add("2020-01-01T09:00", None, "Past."), Err("That's not in the future. Wake-ups are for later; do it now instead.")),
            (add("+2h", None, ""), Err("Add a note for yourself: what to do when you wake up.")),
            (watch("2m", "git log -1"), Err("Couldn't read how often, \"2m\". Use 5m or more, 2h or 1d.")),
            (watch("10m", ""), Err("Give the check: a shell command that prints what you watch, and prints something else when it changes.")),
        ] {
            let expected = expected.map(|made| format!("Scheduled {made}")).map_err(str::to_owned);
            assert_eq!(said(&typed, verb).await, expected);
        }
        assert!(said(&typed, watch("10m", "git log -1")).await.unwrap().ends_with("Cancel it with: kuvo-wake cancel ID"));
        assert_eq!(
            said(&typed, Verb::List).await.unwrap(),
            "1893996000-ID  Mon Jan 7, 09:00  Check CI. | 1894608000-ID-weekdays@1100  Mon Jan 14, 11:00 (every weekdays)  Weekdays. | ID  watch every 10m: git log -1  ->  Say what changed."
        );
        let id = wakes.places().database.read(|tables| tables.wakes("bot_a")).unwrap()[0].letters.clone();
        let mut result = WakeResult::default();
        assert_eq!(wakes.run_verb("ses_a", Verb::Cancel { id: id.clone() }, &tools, &mut result).await.unwrap(), format!("Canceled {id} (CI)."));
        assert_eq!((result.cancel_summary.as_deref(), result.canceled), (Some("CI"), Some(id)));
        let gone = async |names| said(names, Verb::Cancel { id: "nope".into() }).await.unwrap_err();
        assert_eq!(gone(&typed).await, "No wake-up \"nope\". See kuvo-wake list.");
        let named = Names::command(Some("bot_a"));
        assert_eq!(gone(&named).await, "No wake-up \"nope\". See kuvo-wake bot_a list.");
        assert_eq!(gone(&tools).await, "No wake-up \"nope\". See list_wake_ups.");
    }
}
