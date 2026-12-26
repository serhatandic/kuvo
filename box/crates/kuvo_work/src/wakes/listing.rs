//! A conversation's or a bot's wake-ups and watches as its clients are told of them.

use kuvo_protocol::display_words::WHEN_BACK;
use kuvo_store::wakes as kept;
use serde::Serialize;

/// How often a wake-up comes back, as its name says (the app's `Wakes.Repeat`): 30m, 2h, 1d, 1w or
/// weekdays, within a year; none for anything else.
pub fn repeat_text(text: &str) -> Option<&str> {
    if text == "weekdays" {
        return Some(text);
    }
    let (count, unit) = text.split_at(text.len().checked_sub(1)?);
    if count.is_empty()
        || count.len() > 6
        || count.starts_with('0')
        || !count.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let count: u32 = count.parse().ok()?;
    let fits = match unit {
        "m" => (5..=525_600).contains(&count),
        "h" => count <= 8_760,
        "d" => count <= 366,
        "w" => count <= 52,
        _ => false,
    };
    fits.then_some(text)
}

/// A wake-up as a client takes it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Wake {
    pub id: String,
    pub due: f64,
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
    pub summary: String,
    /// Its letters, which a repeating one keeps.
    pub cancel_key: String,
}

/// A watch as a client takes it.
#[derive(Clone, Debug, Serialize)]
pub struct Watch {
    pub letters: String,
    pub every: String,
    pub check: String,
    pub note: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits: Option<Waiting>,
}

/// Why a watch's check doesn't run now, and what the person may do about it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Waiting {
    pub words: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow: Option<Allow>,
}

/// What the person is asked before they allow a watch.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Allow {
    pub question: String,
    /// What it's for, and why they're asked.
    pub about: String,
    /// The whole command: what they allow is what they saw (`Wakes::allow_watch`).
    pub check: String,
}

impl Waiting {
    fn of(watch: &kept::Watch, summary: &str, bot: bool) -> Option<Self> {
        let why = match watch.reading.waits? {
            kept::Waits::Refused => return Some(Self { words: "Your permissions don’t let it run".into(), allow: None }),
            kept::Waits::Ruled => "Your permissions ask before this command.",
            kept::Waits::Asks if bot => "This bot asks before it runs commands.",
            kept::Waits::Asks => "This session asks before it runs commands.",
        };
        let end = if summary.ends_with(['.', '!', '?', '…']) { "" } else { "." };
        Some(Self {
            words: "Paused until you allow it".into(),
            allow: Some(Allow {
                question: format!("Let this check run {}?", often(&watch.every)),
                about: format!("{summary}{end} {why}"),
                check: watch.check.clone(),
            }),
        })
    }
}

/// How often a watch checks, in a sentence: "every hour", "every 10 min".
fn often(every: &str) -> String {
    let unit = match every.chars().next_back() {
        Some('m') => "min",
        Some('h') => "hour",
        Some('d') => "day",
        _ => return "by itself".into(),
    };
    match every[..every.len() - 1].parse::<u32>() {
        Ok(1) => format!("every {unit}"),
        Ok(count) if unit == "min" => format!("every {count} min"),
        Ok(count) => format!("every {count} {unit}s"),
        Err(_) => "by itself".into(),
    }
}

/// A folder's wake-ups (the soonest first), its watches and whether they're held.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Listing {
    pub wakes: Vec<Wake>,
    pub watches: Vec<Watch>,
    pub paused: bool,
}

/// Notes and checks on a line each (as lists show them), or whole.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Detail {
    Line,
    Whole,
}

fn shown(text: &str, limit: usize, detail: Detail) -> String {
    match detail {
        Detail::Whole => text.to_owned(),
        Detail::Line => one_line(text, limit),
    }
}

/// Text on one line, at most `limit` characters (tabs and line ends as spaces).
pub fn one_line(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .map(|ch| {
            if matches!(ch, '\t' | '\r' | '\n') {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

/// The repeat as a client is told it: without the time of day it keeps, and none for one it can't read.
pub(super) fn every(repeat: &str) -> Option<&str> {
    repeat_text(repeat.split('@').next().unwrap_or_default())
}

impl Listing {
    pub fn of(all: &kept::Contents, detail: Detail) -> Self {
        let note = |note: &str| shown(&kuvo_store::bot_words::as_set(note), 400, detail);
        Self {
            wakes: all.wakes.iter().map(|wake| Wake {
                id: wake.name.clone(),
                due: wake.due.unwrap_or(WHEN_BACK) as f64,
                note: note(&wake.note),
                every: wake.repeat.as_deref().and_then(every).map(str::to_owned),
                summary: wake_summary(&wake.note, wake.summary.as_deref()),
                cancel_key: wake.letters.clone(),
            }).collect(),
            watches: all.watches.iter().map(|watch| (watch, wake_summary(&watch.note, watch.summary.as_deref()))).map(|(watch, summary)| Watch {
                letters: watch.letters.clone(),
                every: watch.every.clone(),
                check: shown(&watch.check, 300, detail),
                note: note(&watch.note),
                waits: Waiting::of(watch, &summary, all.place.session.is_none()),
                summary,
                // (When it's looked at again is no time its check runs.)
                next: u64::try_from(watch.next).ok().filter(|next| *next > 0 && watch.reading.waits.is_none()),
            }).collect(),
            paused: all.place.hold.is_some(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.wakes.is_empty() && self.watches.is_empty()
    }
}

/// The first sentence of a note's first line, as a wake-up's card shows one without a summary.
fn first_sentence(note: &str) -> String {
    let line = note
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let plain = line.replace(['*', '`'], "");
    let plain = plain
        .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '#' | '>' | '-'))
        .trim();
    let mut chars = plain.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if matches!(ch, '.' | '!' | '?' | '…')
            && chars.peek().is_none_or(|(_, next)| next.is_whitespace())
        {
            return plain[..index + ch.len_utf8()].to_owned();
        }
    }
    plain.to_owned()
}

/// A wake-up's or watch's summary: the one its agent gave it, or its note's first sentence, at
/// most 300 characters (as JavaScript counts them).
pub fn wake_summary(note: &str, given: Option<&str>) -> String {
    let given = given
        .map(|given| given.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|given| !given.is_empty());
    let summary = given
        .or_else(|| Some(first_sentence(note)).filter(|first| !first.is_empty()))
        .unwrap_or_else(|| "Wake-up".to_owned());
    let units: Vec<u16> = summary.encode_utf16().collect();
    if units.len() > 300 {
        format!("{}…", String::from_utf16_lossy(&units[..299]).trim_end())
    } else {
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_reads_as_the_app_reads_it() {
        assert_eq!((every("1d@0900"), every("back")), (Some("1d"), None));
        for good in ["5m", "525600m", "8760h", "366d", "52w", "weekdays"] {
            assert_eq!(repeat_text(good), Some(good));
        }
        for bad in ["4m", "08h", "1y", "8761h", "53w", "1234567m", "", "m"] {
            assert_eq!(repeat_text(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_summary_is_the_agents_or_the_first_sentence() {
        assert_eq!(wake_summary("Check it. Then more", None), "Check it.");
        assert_eq!(
            wake_summary("\n## **Look** at v1.2 now", None),
            "Look at v1.2 now"
        );
        assert_eq!(wake_summary("", None), "Wake-up");
        assert_eq!(wake_summary("Note", Some("  A   line \n")), "A line");
        let long = "x".repeat(400);
        assert_eq!(wake_summary(&long, None).chars().count(), 300);
    }
}
