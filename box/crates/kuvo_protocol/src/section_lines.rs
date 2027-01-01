//! What each section of a conversation's Activity says on its one line, with how many it opens: a
//! box words it from what it knows, so every client says the same and none counts anything.

use serde::{Deserialize, Serialize};

use crate::display_words::{CountPiece, age, until};

/// The most of a command's own text that stands for its title.
const TITLE_MOST: usize = 120;

/// A section's line: its words, how many it opens, and how it's marked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct SectionLine {
    /// The words in pieces, drawn one right after the other.
    pub words: Vec<CountPiece>,
    /// Everything the line opens, what ended too.
    pub count: usize,
    /// "waiting", "failed" or "working": the first of them that's so. A client draws none for one
    /// it doesn't know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<String>,
}

/// A line, and when its words change without anything new (Unix ms).
pub type Said = (SectionLine, Option<i64>);

pub const WAITING_FOR_COMMAND: &str = "waiting for a command";

/// The sessions under a conversation, besides its subagents.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sessions {
    pub working: usize,
    pub asking: usize,
    /// At work when their computer was last heard from, which can't be reached now.
    pub away: usize,
    /// Ended in a failure nobody has looked at yet.
    pub failed: usize,
    /// Everything that ended, `failed` too.
    pub ended: usize,
    /// When the last of them ended (Unix ms).
    pub last_ended: Option<f64>,
    /// A computer hasn't said yet what's at work on it.
    pub unheard: bool,
}

/// Each piece after the first follows a comma.
fn joined(pieces: impl IntoIterator<Item = Option<CountPiece>>) -> Vec<CountPiece> {
    let mut all: Vec<CountPiece> = Vec::new();
    for mut piece in pieces.into_iter().flatten() {
        if !all.is_empty() {
            piece.text.insert_str(0, ", ");
            if let Some(short) = &mut piece.short {
                short.insert_str(0, ", ");
            }
        }
        all.push(piece);
    }
    all
}

fn quiet(text: impl Into<String>) -> CountPiece {
    CountPiece { text: text.into(), short: None, attention: false, failed: false }
}

fn some(count: usize, words: &str) -> Option<CountPiece> {
    (count > 0).then(|| quiet(format!("{count} {words}")))
}

fn waiting(count: usize) -> Option<CountPiece> {
    some(count, "waiting on you").map(|piece| CountPiece { short: Some(format!("{count} waiting")), attention: true, ..piece })
}

fn mark(asking: usize, failed: usize, working: usize) -> Option<String> {
    [(asking, "waiting"), (failed, "failed"), (working, "working")]
        .into_iter()
        .find_map(|(count, mark)| (count > 0).then(|| mark.to_owned()))
}

/// "1 waiting on you, 2 at work", "1 failed, 1 at work", "4 at work"; with none of those, when the
/// last one ended. One whose computer can't be reached is "away", never counted as ended.
pub fn sessions(of: Sessions, now: f64) -> Said {
    sessions_with_commands(of, 0, now)
}

pub fn sessions_with_commands(of: Sessions, commands: usize, now: f64) -> Said {
    let mut words = joined([
        waiting(of.asking),
        some(of.failed, "failed").map(|piece| CountPiece { failed: true, ..piece }),
        some(commands, WAITING_FOR_COMMAND),
        some(of.working, "at work"),
        some(of.away, "away"),
    ]);
    let mut changes_at = None;
    if words.is_empty() {
        words = vec![if of.unheard {
            quiet("checking…")
        } else if let Some(ended) = of.last_ended.and_then(|at| age(at, now)) {
            changes_at = ended.changes_at;
            quiet(format!("last finished {}", ended.words))
        } else {
            quiet("none at work")
        }];
    }
    let count = of.working + commands + of.asking + of.away + of.ended;
    (SectionLine { words, count, mark: mark(of.asking, of.failed, of.working + commands) }, changes_at)
}

/// "1 waiting on you, 2 at work", or "all done".
pub fn subagents(working: usize, asking: usize, done: usize) -> SectionLine {
    let mut words = joined([waiting(asking), some(working, "at work")]);
    if words.is_empty() && done > 0 {
        words.push(quiet("all done"));
    }
    SectionLine { words, count: working + asking + done, mark: mark(asking, 0, working) }
}

/// The commands left running, each its title and since when (Unix ms): the one there is by name
/// ("Follow the merge log, 24m"), more as "3 running, longest 24m".
pub fn commands(running: &[(&str, f64)], now: f64) -> Said {
    let longest = running.iter().map(|(_, started)| *started).min_by(f64::total_cmp).and_then(|started| age(started, now));
    let changes_at = longest.as_ref().and_then(|longest| longest.changes_at);
    // (Under a minute there's no length to say yet.)
    let longest = longest.filter(|longest| longest.short != "now").map(|longest| longest.short);
    let words = match (running, longest) {
        ([], _) => vec![],
        ([(title, _)], Some(longest)) => vec![quiet(*title), quiet(format!(", {longest}"))],
        ([(title, _)], None) => vec![quiet(*title)],
        (all, Some(longest)) => vec![quiet(format!("{} running", all.len())), quiet(format!(", longest {longest}"))],
        (all, None) => vec![quiet(format!("{} running", all.len()))],
    };
    let mark = mark(0, 0, running.len());
    (SectionLine { words, count: running.len(), mark }, changes_at)
}

/// A conversation's wake-ups (each when it's due, Unix ms, and its summary) and the summaries of
/// its watches. A wake-up is what comes next: a watch looks often and mostly finds nothing, so it's
/// never next while a wake-up is planned.
/// `waiting`: how many of the watches wait until the person allows them.
pub fn wakes(wakes: &[(f64, &str)], watches: &[&str], waiting: usize, paused: bool, now: f64) -> Said {
    let count = wakes.len() + watches.len();
    let mut changes_at = None;
    let words = if count == 0 {
        vec![]
    } else if paused {
        vec![quiet("paused")]
    } else if waiting > 0 {
        let words = if waiting == 1 { "a check waits for your OK".to_owned() } else { format!("{waiting} checks wait for your OK") };
        vec![CountPiece { attention: true, ..quiet(words) }]
    } else if let Some((due, summary)) = wakes.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
        match until(*due, now) {
            Some(due) => {
                changes_at = due.changes_at;
                vec![quiet(due.words), quiet(format!(", {summary}"))]
            }
            None => vec![quiet(*summary)],
        }
    } else if let [watch] = watches {
        vec![quiet(*watch)]
    } else {
        vec![quiet(format!("{} checks", watches.len()))]
    };
    let mark = (waiting > 0 && !paused).then(|| "waiting".to_owned());
    (SectionLine { words, count, mark }, changes_at)
}

/// What a command is called: what its agent said it's for, else the start of the command itself.
pub fn command_title(said: Option<&str>, command: &str) -> String {
    let line = |text: &str| -> Option<String> {
        let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
        Some(line.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    let title = said.and_then(line).or_else(|| line(command)).unwrap_or_else(|| "Command".into());
    match title.char_indices().nth(TITLE_MOST) {
        Some((end, _)) => format!("{}…", title[..end].trim_end()),
        None => title,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_800_000_000_000.;
    const MINUTE: f64 = 60_000.;

    fn text(line: &SectionLine) -> String {
        line.words.iter().map(|piece| piece.text.as_str()).collect()
    }

    #[test]
    fn the_sessions_line_says_first_what_needs_you_and_counts_all_it_opens() {
        let ended = Some(NOW - 120. * MINUTE);
        for (of, words, count, mark) in [
            (Sessions { working: 4, ended: 60, last_ended: ended, ..Default::default() }, "4 at work", 64, Some("working")),
            (Sessions { working: 2, asking: 1, ..Default::default() }, "1 waiting on you, 2 at work", 3, Some("waiting")),
            (Sessions { working: 1, failed: 1, ended: 3, last_ended: ended, ..Default::default() }, "1 failed, 1 at work", 4, Some("failed")),
            (Sessions { ended: 3, last_ended: ended, ..Default::default() }, "last finished 2h ago", 3, None),
            (Sessions::default(), "none at work", 0, None),
        ] {
            let (line, changes_at) = sessions(of, NOW);
            assert_eq!((text(&line).as_str(), line.count, line.mark.as_deref()), (words, count, mark), "{of:?}");
            assert_eq!(changes_at.is_some(), words.contains("ago"), "only an age changes by itself");
        }
        let (line, _) = sessions(Sessions { working: 1, asking: 1, failed: 1, ended: 1, ..Default::default() }, NOW);
        assert_eq!(line.words.iter().map(|piece| (piece.attention, piece.failed)).collect::<Vec<_>>(), [(true, false), (false, true), (false, false)]);
        assert_eq!(line.words[0].fitting(false), "1 waiting");
    }

    /// A computer that can't be reached, or hasn't answered yet, is never taken for one with
    /// nothing at work.
    #[test]
    fn a_computer_out_of_reach_never_reads_as_done() {
        let ended = Some(NOW - 120. * MINUTE);
        let (away, _) = sessions(Sessions { away: 2, ended: 3, last_ended: ended, ..Default::default() }, NOW);
        assert_eq!((text(&away).as_str(), away.count, away.mark), ("2 away", 5, None));
        let (some, _) = sessions(Sessions { working: 1, away: 1, ..Default::default() }, NOW);
        assert_eq!(text(&some), "1 at work, 1 away");
        let (unheard, _) = sessions(Sessions { unheard: true, ended: 3, last_ended: ended, ..Default::default() }, NOW);
        assert_eq!(text(&unheard), "checking…");
    }

    #[test]
    fn the_subagents_line_says_who_works_or_that_all_are_done() {
        assert_eq!(text(&subagents(2, 0, 5)), "2 at work");
        assert_eq!(text(&subagents(1, 1, 0)), "1 waiting on you, 1 at work");
        assert_eq!((text(&subagents(0, 0, 24)).as_str(), subagents(0, 0, 24).count), ("all done", 24));
        assert_eq!(subagents(0, 0, 0), SectionLine::default());
    }

    #[test]
    fn the_commands_line_names_the_one_there_is_and_says_the_longest_of_more() {
        let long = NOW - 24. * MINUTE;
        let (one, changes_at) = commands(&[("Follow the merge log", long)], NOW);
        assert_eq!(text(&one), "Follow the merge log, 24m");
        assert_eq!(changes_at, Some((long + 25. * MINUTE) as i64));
        let (three, _) = commands(&[("a", NOW - MINUTE), ("b", long), ("c", NOW)], NOW);
        assert_eq!((text(&three).as_str(), three.count), ("3 running, longest 24m", 3));
        assert_eq!(text(&commands(&[("Build", NOW - 5_000.)], NOW).0), "Build");
        assert_eq!(text(&commands(&[("a", NOW), ("b", NOW)], NOW).0), "2 running");
        assert_eq!(commands(&[], NOW), (SectionLine::default(), None));
    }

    #[test]
    fn a_wake_up_is_next_however_soon_a_watch_looks() {
        let planned = [(NOW + 21. * MINUTE, "Check the build"), (NOW + 7. * MINUTE, "Hourly heartbeat")];
        let (line, changes_at) = wakes(&planned, &["Watch the tests"], 0, false, NOW);
        assert_eq!((text(&line).as_str(), line.count), ("in 7m, Hourly heartbeat", 3));
        assert!(changes_at.is_some());
        assert_eq!(text(&wakes(&planned, &[], 0, true, NOW).0), "paused");
        assert_eq!(text(&wakes(&[], &["Watch the tests"], 0, false, NOW).0), "Watch the tests");
        assert_eq!(text(&wakes(&[], &["a", "b"], 0, false, NOW).0), "2 checks");
        assert_eq!(wakes(&[], &[], 0, true, NOW).0, SectionLine::default());
        // One that waits for you is said before what comes next.
        for (waiting, words) in [(1, "a check waits for your OK"), (2, "2 checks wait for your OK")] {
            let line = wakes(&planned, &["a", "b"], waiting, false, NOW).0;
            assert_eq!((text(&line).as_str(), line.words[0].attention, line.mark.as_deref()), (words, true, Some("waiting")));
        }
        assert_eq!(wakes(&planned, &["a"], 1, true, NOW).0.mark, None);
    }

    #[test]
    fn a_command_is_called_what_its_agent_said_or_how_it_starts() {
        assert_eq!(command_title(Some("Follow the merge log"), "tail -f a.log"), "Follow the merge log");
        for none in [None, Some(""), Some(" \n ")] {
            assert_eq!(command_title(none, "\n  cargo   build \n&& ./run"), "cargo build");
        }
        let long = command_title(None, &"é".repeat(400));
        assert_eq!((long.chars().count(), long.ends_with('…')), (TITLE_MOST + 1, true));
    }
}
