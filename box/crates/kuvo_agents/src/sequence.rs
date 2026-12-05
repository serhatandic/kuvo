//! One order for the turns' ends on this computer. Each end is stamped on its conversation
//! (`time.sequence`) and then said (`InboxEvent::Ended`), one after another, by the one actor that
//! runs the turns: so the ends are said in the order of their numbers, and whoever heard every end
//! up to a number knows that any conversation stamped later than that ended after. A listener
//! that missed some looks back at exactly those.
//!
//! A conversation that ended no turn since this was kept has no number: it ended before any.
//!
//! The numbers only grow, across restarts too: a block of them is kept on disk before any of it is
//! handed out, and a box that starts again begins past the last block it kept, and past the time
//! (ms), so a lost or unreadable file doesn't start them again below the ones handed out.

use std::{io, path::PathBuf};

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
                // (Tried again at the next end. The conversations' own writes would be failing too;
                // a restart still begins past the time.)
                Err(error) => eprintln!("Kuvo could not keep the turns' order: {error}"),
            }
        }
        let number = self.next;
        self.next += 1;
        number
    }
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
}
