//! One order for the turns' ends on this computer. Each end gets the next number, is noted with it
//! in this computer's own list of turns' ends (`run/agents/turn-ends`), and then said
//! (`InboxEvent::Ended`), one after another, by the one actor that runs the turns: so the ends are
//! said in the order of their numbers, and whoever heard every end up to a number knows that any
//! end noted later came after. A listener that missed some looks back at exactly those.
//!
//! The list is the actor's own: nothing else writes it, so noting an end never waits on anyone
//! (a conversation's header can be held by a client's write; a turn's end never waits for it, nor
//! does any other conversation's). It's noted in memory first, where every look back reads it, and
//! then on disk, for the look back after a restart: an end whose note can't be written is still
//! found while the box runs, and written with the next note that can be.
//!
//! The numbers mean something only on this computer: none is written on a conversation, so none
//! travels with one to a client, another computer, or a fork.
//!
//! The numbers only grow, across restarts too: a block of them is kept on disk before any of it is
//! handed out, and a box that starts again begins past the last block it kept, and past the time
//! (ms), so a lost or unreadable file doesn't start them again below the ones handed out.
//!
//! As an update switches residents, the new one claims the computer's files before it starts its
//! turns (`kuvo_store::fence`): from then on the old one's writes, its notes among them, are
//! refused. So every end the old one noted is on disk before the new one reads the list, and its
//! look back from what was told finds them, whatever their numbers; an end the old one makes after
//! that isn't noted anywhere (nor is anything else it writes then).

use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub struct Sequence {
    file: PathBuf,
    next: u64,
    /// The last number of the block kept on disk: past it, the next block is kept first.
    kept: u64,
    /// The last that may have been handed out before this start.
    before: u64,
}

impl Sequence {
    /// How many numbers are kept on disk at a time.
    const BLOCK: u64 = 4096;

    /// The sequence kept in `file`, going on past every number it may have handed out. (Read once
    /// as the box starts: a few bytes.)
    pub fn open(file: PathBuf) -> Self {
        let kept = match std::fs::read_to_string(&file) {
            Ok(text) => text.trim().parse::<u64>().unwrap_or_else(|_| {
                eprintln!("Kuvo could not read the turns' order in {}.", file.display());
                0
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => {
                eprintln!("Kuvo could not read the turns' order in {}: {error}", file.display());
                0
            }
        };
        let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
        let before = kept.max(now);
        Self { file, next: before.saturating_add(1), kept, before }
    }

    /// The last number that may have been handed out before this start: every end said before it
    /// has one no greater.
    pub fn said_before(&self) -> u64 {
        self.before
    }

    /// The next number: greater than any handed out before, here or before a restart.
    pub async fn next(&mut self) -> u64 {
        if self.next > self.kept {
            let kept = self.next.saturating_add(Self::BLOCK - 1);
            let file = self.file.clone();
            let written = tokio::task::spawn_blocking(move || {
                kuvo_store::files::write_atomic(&file, kept.to_string().as_bytes())
            })
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)));
            match written {
                Ok(()) => self.kept = kept,
                // (Tried again at the next end. A restart still begins past the time.)
                Err(error) => eprintln!("Kuvo could not keep the turns' order: {error}"),
            }
        }
        let number = self.next;
        self.next += 1;
        number
    }
}

/// The turns' ends noted, as every look back reads them.
#[derive(Debug, Default)]
struct Noted {
    /// Every end from here on is among `ends`.
    reach: u64,
    /// Each end's conversation, by its number.
    ends: BTreeMap<u64, String>,
}

/// The turns' ends as they are now: every one from `reach` on, each conversation's last.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EndsNow {
    pub reach: u64,
    pub last: BTreeMap<String, u64>,
}

/// Reads the turns' ends noted so far, while they're noted.
#[derive(Clone, Debug)]
pub struct NotedEnds(Arc<Mutex<Noted>>);

impl NotedEnds {
    pub fn now(&self) -> EndsNow {
        let noted = self.0.lock().expect("turns' ends");
        let mut last = BTreeMap::new();
        for (number, session) in &noted.ends {
            last.insert(session.clone(), *number);
        }
        EndsNow { reach: noted.reach, last }
    }
}

/// Each turn's end, numbered and noted (by the actor that runs the turns, alone).
pub struct TurnEnds {
    sequence: Sequence,
    file: PathBuf,
    noted: Arc<Mutex<Noted>>,
    /// The file is to be written whole at the next note: it's missing, cut short, or a note
    /// couldn't be added to it.
    rewrite: bool,
    /// `KEEP` (fewer in a test).
    keep: usize,
}

impl TurnEnds {
    /// How many ends are kept: the list is cut back to these once it holds twice as many. (A
    /// listener behind by more looks back by time, with a margin.)
    const KEEP: usize = 8192;

    /// The order kept in `run/agents/sequence`, and the ends noted in `run/agents/turn-ends`.
    /// (Read once as the box starts.)
    pub fn open(agents_run: &std::path::Path) -> Self {
        let sequence = Sequence::open(agents_run.join("sequence"));
        let file = agents_run.join("turn-ends");
        let read = match std::fs::read_to_string(&file) {
            Ok(text) => parse(&text).map(|noted| (noted, !text.ends_with('\n'))).or_else(|| {
                eprintln!("Kuvo could not read the turns' ends in {}.", file.display());
                None
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                eprintln!("Kuvo could not read the turns' ends in {}: {error}", file.display());
                None
            }
        };
        // A list begun now (none kept, or none readable) has every end from this start on: a
        // listener that heard less looks back by time.
        let (noted, rewrite) = read.unwrap_or_else(|| {
            (Noted { reach: sequence.said_before().saturating_add(1), ends: BTreeMap::new() }, true)
        });
        Self { sequence, file, noted: Arc::new(Mutex::new(noted)), rewrite, keep: Self::KEEP }
    }

    /// The last number that may have been handed out before this start.
    pub fn said_before(&self) -> u64 {
        self.sequence.said_before()
    }

    pub fn noted(&self) -> NotedEnds {
        NotedEnds(self.noted.clone())
    }

    /// `session`'s turn ended: its number, noted (in memory at once, where every look back reads
    /// it; then on disk) before it's handed back to be said.
    pub async fn note(&mut self, session: &str) -> u64 {
        let number = self.sequence.next().await;
        let whole = {
            let mut noted = self.noted.lock().expect("turns' ends");
            noted.ends.insert(number, session.to_owned());
            if noted.ends.len() > 2 * self.keep {
                while noted.ends.len() > self.keep {
                    let (cut, _) = noted.ends.pop_first().expect("an end");
                    noted.reach = noted.reach.max(cut.saturating_add(1));
                }
                self.rewrite = true;
            }
            self.rewrite.then(|| render(&noted))
        };
        let line = format!("{number} {session}\n");
        let file = self.file.clone();
        let written = tokio::task::spawn_blocking(move || match whole {
            Some(text) => kuvo_store::files::write_atomic(&file, text.as_bytes()),
            None => append(&file, line.as_bytes()),
        })
        .await
        .unwrap_or_else(|error| Err(io::Error::other(error)));
        match written {
            Ok(()) => self.rewrite = false,
            Err(error) => {
                if !self.rewrite {
                    eprintln!("Kuvo could not note where coding-agent session {session} ended: {error}");
                }
                self.rewrite = true;
            }
        }
        number
    }
}

/// The list as written: where it reaches from, then each end, one a line.
fn render(noted: &Noted) -> String {
    let mut text = format!("from {}\n", noted.reach);
    for (number, session) in &noted.ends {
        text.push_str(&format!("{number} {session}\n"));
    }
    text
}

/// The list read back; none when it isn't one. A last line cut short (the box stopped as it was
/// written) is left out: its end was never said.
fn parse(text: &str) -> Option<Noted> {
    let complete = &text[..text.rfind('\n')? + 1];
    let mut lines = complete.lines();
    let reach = lines.next()?.strip_prefix("from ")?.parse().ok()?;
    let mut ends = BTreeMap::new();
    for line in lines {
        let Some((number, session)) = line.split_once(' ') else { continue };
        let (Ok(number), true) = (number.parse::<u64>(), crate::session_store::valid_id(session)) else {
            continue;
        };
        if number >= reach {
            ends.insert(number, session.to_owned());
        }
    }
    Some(Noted { reach, ends })
}

/// A note added to the list (one write, to a file only this computer's runs write).
fn append(file: &std::path::Path, line: &[u8]) -> io::Result<()> {
    kuvo_store::fence::check()?;
    let mut list = std::fs::OpenOptions::new().append(true).open(file)?;
    list.write_all(line)?;
    list.sync_data()
}

#[cfg(test)]
mod tests {
    use super::*;

    // A box that starts again goes on past every number it handed out, however few of its block it
    // used, and past a block it was writing as it stopped; and past the time, when the file is lost.
    #[tokio::test]
    async fn the_order_goes_on_past_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("run/agents/sequence");
        let mut first = Sequence::open(file.clone());
        let (one, two) = (first.next().await, first.next().await);
        assert!(one < two, "{one} then {two}");
        assert!(first.said_before() < one);
        drop(first);
        // (Far past the time, as a box whose clock went back would have it.)
        std::fs::write(&file, (two + 1_000_000_000).to_string()).unwrap();
        let mut again = Sequence::open(file.clone());
        assert_eq!(again.said_before(), two + 1_000_000_000);
        let three = again.next().await;
        assert!(three > two + 1_000_000_000, "{three} after a restart, {two} before");
        for _ in 0..Sequence::BLOCK + 3 {
            again.next().await;
        }
        let last = again.next().await;
        drop(again);
        let after = Sequence::open(file.clone());
        assert!(after.said_before() >= last, "{} after a restart, {last} before", after.said_before());
        std::fs::remove_file(&file).unwrap();
        let clock = jiff::Timestamp::now().as_millisecond() as u64;
        let mut lost = Sequence::open(file);
        assert!(lost.next().await > clock, "past the time");
    }

    // The ends noted are read back after a restart, each conversation's last, from where the list
    // began; one whose note couldn't be written is still read while the box runs, and written with
    // the next note that can be. Cut back once it's long, it reaches only from what it kept.
    #[tokio::test]
    async fn the_ends_noted_outlast_a_restart_and_a_note_that_couldnt_be_written() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run/agents");
        let mut ends = TurnEnds::open(&run);
        let reach = ends.noted().now().reach;
        assert_eq!(reach, ends.said_before() + 1, "every end from this start on");
        let one = ends.note("ses_one").await;
        let two = ends.note("ses_two").await;
        let again = ends.note("ses_one").await;
        assert!(one < two && two < again);
        let now = ends.noted().now();
        assert_eq!(now.last, BTreeMap::from([("ses_one".into(), again), ("ses_two".into(), two)]));
        // The list can't be written (a folder where it goes): the end is noted all the same.
        let list = run.join("turn-ends");
        std::fs::remove_file(&list).unwrap();
        std::fs::create_dir(&list).unwrap();
        let unwritten = ends.note("ses_three").await;
        assert_eq!(ends.noted().now().last.get("ses_three"), Some(&unwritten));
        std::fs::remove_dir(&list).unwrap();
        let after = ends.note("ses_four").await;
        drop(ends);
        let restarted = TurnEnds::open(&run);
        let now = restarted.noted().now();
        assert_eq!(now.reach, reach, "it reaches as far back as before");
        assert_eq!(now.last.get("ses_three"), Some(&unwritten), "written with the next");
        assert_eq!(now.last.get("ses_four"), Some(&after));
        assert_eq!(now.last.get("ses_one"), Some(&again));
        assert!(restarted.said_before() >= after);
        // A last line cut short as the box stopped is left out; the next note goes on a line of its
        // own.
        let mut written = std::fs::read_to_string(&list).unwrap();
        written.push_str(&format!("{} ses_cu", after + 100));
        std::fs::write(&list, &written).unwrap();
        let mut cut = TurnEnds::open(&run);
        assert_eq!(cut.noted().now().last.get("ses_cu"), None);
        let five = cut.note("ses_five").await;
        drop(cut);
        let now = TurnEnds::open(&run).noted().now();
        assert_eq!(now.last.get("ses_five"), Some(&five));
        assert_eq!(now.last.get("ses_four"), Some(&after));
    }

    #[tokio::test]
    async fn a_long_list_is_cut_back_and_reaches_only_from_what_it_kept() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run/agents");
        let mut ends = TurnEnds::open(&run);
        ends.keep = 8;
        let first = ends.note("ses_first").await;
        for _ in 0..2 * ends.keep {
            ends.note("ses_many").await;
        }
        let now = ends.noted().now();
        assert!(now.reach > first, "{} past {first}", now.reach);
        assert_eq!(now.last.get("ses_first"), None);
        drop(ends);
        let restarted = TurnEnds::open(&run).noted().now();
        assert_eq!(restarted, now);
    }
}
