//! What an agent does with its own wake-ups and watches (add, watch, list, cancel), by its tools or
//! by `kuvo-wake`: the checks and the words of both.

use std::{
    future::Future,
    path::{Path, PathBuf},
};

use jiff::{Timestamp, civil::DateTime, tz::TimeZone};

use super::{
    Wakes, clock,
    fire::now,
    folder::{names, text},
    routes::Said,
};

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

fn first_line(file: &Path) -> String {
    text(file).lines().next().unwrap_or_default().to_owned()
}

/// What a folder has waiting, a line each.
fn listed(folder: &Path, zone: &TimeZone) -> String {
    let canceled = |letters: &str| folder.join("inbox/cancel").join(letters).exists()
        || !matches!(super::inbox::cancelled(folder, letters), Ok(false));
    let mut lines = Vec::new();
    for at in ["wakes", "inbox/wakes"] {
        let mut ids = names(&folder.join(at));
        ids.sort();
        for id in ids {
            let file = folder.join(at).join(&id);
            if !file.is_file() {
                continue;
            }
            let mut parts = id.splitn(3, '-');
            let (due, letters, every) = (
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
                parts.next(),
            );
            if canceled(letters) {
                continue;
            }
            let every = every
                .map(|every| format!(" (every {})", every.split('@').next().unwrap_or_default()))
                .unwrap_or_default();
            if super::back::waits(&id) {
                lines.push(format!("{id}  once the user is back  {}", first_line(&file)));
                continue;
            }
            let due = readable(zone, due.parse().unwrap_or_default());
            lines.push(format!("{id}  {due}{every}  {}", first_line(&file)));
        }
    }
    for at in ["watches", "inbox/watches"] {
        let mut all = names(&folder.join(at));
        all.sort();
        for letters in all {
            let watch = folder.join(at).join(&letters);
            if !watch.join("check").is_file() || canceled(&letters) {
                continue;
            }
            let (every, check, note) = (
                text(&watch.join("every")),
                first_line(&watch.join("check")),
                first_line(&watch.join("note")),
            );
            let paused = if watch.join("paused").exists() { " (paused: its check prints something new every run)" } else { "" };
            lines.push(format!(
                "{letters}  watch every {every}{paused}: {check}  ->  {note}"
            ));
        }
    }
    if lines.is_empty() {
        "No wake-ups scheduled.".to_owned()
    } else {
        lines.join("\n")
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    wake_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel_summary: Option<String>,
    /// What `bot_change` did, with its Undo, or the bot `bot_propose` suggested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<serde_json::Value>,
}

/// A wake-up or watch canceled by its ID (or a wake-up's letters, which a repeating one keeps).
async fn canceled(folder: &Path, id: &str, names: &Names, result: &mut WakeResult) -> Result<String, String> {
    let _firing = super::fire::lock(folder, ".firing", std::time::Duration::from_secs(2)).await
        .map_err(|_| "A wake-up is being sent. Try again in a moment.".to_owned())?;
    let _watching = super::fire::lock(folder, ".watching", std::time::Duration::from_secs(2)).await
        .map_err(|_| "A watch is being checked. Try again in a moment.".to_owned())?;
    let key = super::inbox::find_key(folder, id, false)
        .and_then(|wake| if wake.is_some() { Ok(wake) } else { super::inbox::find_key(folder, id, true) })
        .map_err(|error| format!("Couldn't read wake-ups: {error}"))?;
    let Some(key) = key else {
        return Err(names.none(id));
    };
    let summary = super::inbox::cancel_summary(folder, &key).or_else(|| {
        // A new command may still be in the sandbox's writable inbox. Take it by the usual
        // promotion path (we hold both resident locks), never read its files directly.
        if super::inbox::pending(folder) {
            let _ = super::inbox::take(folder, now() as u64);
        }
        super::inbox::cancel_summary(folder, &key)
    });
    super::inbox::cancel(folder, &key).map_err(|error| format!("Couldn't cancel {id}: {error}"))?;
    result.cancel_summary = summary;
    Ok(match &result.cancel_summary {
        Some(summary) => format!("Canceled {id} ({summary})."),
        None => format!("Canceled {id}."),
    })
}

impl Wakes {
    /// `verb` for a bot's folder (`bot`), else the conversation `session`'s, made with its first
    /// wake-up or watch: what it says, or why it was refused.
    pub async fn run_verb(
        &self,
        bot: Option<&Path>,
        session: &str,
        verb: Verb,
        names: &Names,
        result: &mut WakeResult,
    ) -> Result<String, String> {
        let own = self.roots().sessions.join(session);
        let folder = bot.map_or(own, Path::to_path_buf);
        let fresh = bot.is_none() && !folder.join("session").is_file();
        let said = verb_in(folder, fresh, verb, names, result, || self.folder_for(session)).await;
        if said.is_ok() {
            self.changed();
            self.inner.waiting.send_modify(|count| *count += 1);
        }
        said
    }
}

/// `verb` in `folder`; `fresh`: it isn't there yet, and comes of `make` once what's asked checks
/// out.
pub(crate) async fn verb_in<F: Future<Output = Option<PathBuf>>>(
    folder: PathBuf,
    fresh: bool,
    verb: Verb,
    names: &Names,
    result: &mut WakeResult,
    make: impl FnOnce() -> F,
) -> Result<String, String> {
    let zone = clock::zone_of(&folder);
    let made = || async {
        if !fresh {
            return Ok(folder.clone());
        }
        make()
            .await
            .ok_or_else(|| format!("Couldn't keep it in {}.", folder.display()))
    };
    match verb {
        Verb::List if fresh => Ok("No wake-ups scheduled.".into()),
        Verb::List => Ok(listed(&folder, &zone)),
        Verb::Cancel { id } => canceled(&folder, &id, names, result).await,
        Verb::WhenBack { summary, note } => {
            let summary = summed(summary.as_deref())?;
            if note.is_empty() {
                return Err("Add a note for yourself: what to do when they're back.".into());
            }
            let folder = made().await?;
            let (id, again) = super::back::add(&folder, summary.as_deref(), &note).await.map_err(|Said(words)| words)?;
            Ok(if again {
                format!("Your note was added to the wake-up you already have for that ({id}).")
            } else {
                format!("You'll be woken once, when they're back after a real absence ({id}). Cancel it with {}.", names.cancel)
            })
        }
        Verb::Add {
            when,
            every,
            summary,
            note,
        } => {
            let (every, summary) = (every.as_deref(), summary.as_deref());
            let due = seconds(&when, &zone, now()).ok_or_else(|| {
                    format!("Couldn't read the time \"{when}\". Use +30m, +2h, +1d, or a time like 2026-10-16T09:00.")
                })?;
            if let Some(every) = every.filter(|every| !clock::repeats(every)) {
                return Err(format!(
                    "Couldn't read the repeat \"{every}\". Use 30m, 2h, 1d, 1w (at least 5m), or weekdays."
                ));
            }
            let summary = summed(summary)?;
            if note.is_empty() {
                return Err("Add a note for yourself: what to do when you wake up.".into());
            }
            let every = every.map(|every| every.split('@').next().unwrap_or_default());
            let shifted = if every == Some("weekdays") {
                clock::next_weekday(&zone, due)
            } else {
                due
            };
            if shifted <= now() + 30 {
                return Err(
                    "That's not in the future. Wake-ups are for later; do it now instead.".into(),
                );
            }
            let folder = made().await?;
            let id = Wakes::add_wake(&folder, due, every, summary.as_deref(), &note)
                .map_err(|Said(words)| words)?;
            result.wake_at = shifted.checked_mul(1000);
            let then = every
                .map(|every| format!(", then every {every} until canceled"))
                .unwrap_or_default();
            Ok(format!(
                "Scheduled {id} for {}{then}.",
                readable(&zone, shifted)
            ))
        }
        Verb::Watch {
            every,
            check,
            summary,
            note,
        } => {
            let summary = summary.as_deref();
            if !super::routes::period(&every) {
                return Err(format!(
                    "Couldn't read how often, \"{every}\". Use 5m or more, 2h or 1d."
                ));
            }
            if check.is_empty() {
                return Err("Give the check: a shell command that prints what you watch, and prints something else when it changes.".into());
            }
            let summary = summed(summary)?;
            if note.is_empty() {
                return Err("Add a note for yourself: what to do when it changes.".into());
            }
            let folder = made().await?;
            let letters = Wakes::add_watch(&folder, &every, &check, summary.as_deref(), &note)
                .map_err(|Said(words)| words)?;
            Ok(format!(
                "Watching ({letters}): every {every} the check runs, without you, and when what it prints changes (not the first time), you wake up with the new output. Cancel it with: {} {letters}",
                names.cancel
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[tokio::test]
    async fn cancellation_names_the_summary_the_user_would_see() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        std::fs::create_dir_all(folder.join("wakes")).unwrap();
        std::fs::write(folder.join("wakes/1894000000-Cancel"), "Check the build. Then report.").unwrap();
        let said = canceled(folder, "Cancel", &Names::tools(), &mut WakeResult::default()).await.unwrap();
        assert_eq!(said, "Canceled Cancel (Check the build.).");
        assert!(!folder.join("wakes/1894000000-Cancel").exists());

        std::fs::create_dir_all(folder.join("inbox/wakes")).unwrap();
        std::fs::create_dir_all(folder.join("inbox/summaries")).unwrap();
        std::fs::write(folder.join("inbox/wakes/1894000000-Stage1"), "More detail").unwrap();
        std::fs::write(folder.join("inbox/summaries/Stage1"), "Check staged work").unwrap();
        assert_eq!(canceled(folder, "Stage1", &Names::tools(), &mut WakeResult::default()).await.unwrap(), "Canceled Stage1 (Check staged work).");
        assert!(!folder.join("wakes/1894000000-Stage1").exists());
    }

    /// What each says (ids aside), named as the one who asked names it.
    #[tokio::test]
    async fn each_verb_says_what_it_did_and_why_not() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        std::fs::write(folder.join("timezone"), "Europe/Istanbul").unwrap();
        let ids = regex::Regex::new(r"(?m)([0-9]{10}-|\(|cancel |^)[A-Za-z0-9]{6}\b( for|\)|$|-|  )").unwrap();
        let said = async |names: &Names, verb: Verb| {
            let said = verb_in(folder.to_owned(), false, verb, names, &mut WakeResult::default(), || async { None }).await;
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
        let gone = async |names| said(names, Verb::Cancel { id: "nope".into() }).await.unwrap_err();
        assert_eq!(gone(&typed).await, "No wake-up \"nope\". See kuvo-wake list.");
        let named = Names::command(Some("bot_a"));
        assert_eq!(gone(&named).await, "No wake-up \"nope\". See kuvo-wake bot_a list.");
        assert_eq!(gone(&tools).await, "No wake-up \"nope\". See list_wake_ups.");
    }
}
