//! What an open Activity card keeps in place. Its rows say what's so at once, but which lines,
//! rows and pictures it has changes only where that moves nothing under the pointer: an ended
//! session's row stays, quieter, until another takes its place; a section stays though it emptied;
//! what's new waits while the pointer is on the card. Opened again, the card starts over.

use std::collections::BTreeSet;

use crate::activity_sections::Section;

/// The most sessions the card shows under their line.
pub(super) const ROWS: usize = 5;
/// The pictures in its one row of them.
pub(super) const PICTURES: usize = 3;

/// How a session's row stands, the first of them shown first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Standing {
    /// It waits on you.
    Waiting,
    /// It failed, and nobody has opened it since.
    Failed,
    Working,
    /// At work when its computer was last heard from, which can't be reached now.
    Away,
    Ended,
}

/// What there is now.
#[derive(Default)]
pub(super) struct Now {
    /// The sections with something to say.
    pub sections: Vec<Section>,
    /// Every session, in its box's order.
    pub sessions: Vec<(String, Standing)>,
    /// The pictures, the newest first.
    pub pictures: Vec<String>,
}

#[derive(Default)]
pub(super) struct Held {
    /// Drawn since it was opened.
    open: bool,
    sections: BTreeSet<Section>,
    rows: Vec<String>,
    pictures: Vec<String>,
}

impl Held {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn has(&self, section: Section) -> bool {
        self.sections.contains(&section)
    }

    pub fn rows(&self) -> &[String] {
        &self.rows
    }

    pub fn pictures(&self) -> &[String] {
        &self.pictures
    }

    /// Takes what there is now. `pointed`: the pointer is on the card, so nothing moves.
    pub fn settle(&mut self, now: Now, pointed: bool) {
        let fresh = !std::mem::replace(&mut self.open, true);
        if pointed && !fresh {
            return;
        }
        self.sections.extend(now.sections);
        self.pictures = now.pictures.into_iter().take(PICTURES).collect();
        if fresh {
            self.rows.clear();
        }
        self.settle_rows(&now.sessions);
    }

    fn settle_rows(&mut self, sessions: &[(String, Standing)]) {
        let standing = |id: &str| sessions.iter().find(|(session, _)| session == id).map_or(Standing::Ended, |(_, standing)| *standing);
        let mut new: Vec<_> = sessions.iter().filter(|(id, standing)| *standing != Standing::Ended && !self.rows.contains(id)).collect();
        new.sort_by_key(|(_, standing)| *standing);
        for (id, stands) in new {
            let ended = self.rows.iter().position(|row| standing(row) == Standing::Ended);
            // (One that waits on you is always there: the last row that needs nothing makes room.)
            let quiet = || self.rows.iter().rposition(|row| standing(row) >= Standing::Working).filter(|_| *stands == Standing::Waiting);
            if let Some(at) = ended {
                self.rows[at] = id.clone();
            } else if self.rows.len() < ROWS {
                self.rows.push(id.clone());
            } else if let Some(at) = quiet() {
                self.rows[at] = id.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Standing::*;

    fn now(sessions: &[(&str, Standing)]) -> Now {
        Now { sessions: sessions.iter().map(|(id, standing)| (id.to_string(), *standing)).collect(), ..Default::default() }
    }

    fn open(sessions: &[(&str, Standing)]) -> Held {
        let mut held = Held::default();
        held.settle(now(sessions), true);
        held
    }

    #[test]
    fn it_opens_with_what_needs_you_first() {
        let held = open(&[("a", Working), ("b", Ended), ("c", Away), ("d", Failed), ("e", Waiting), ("f", Working), ("g", Working), ("h", Working)]);
        assert_eq!(held.rows(), ["e", "d", "a", "f", "g"], "and never what ended");
    }

    #[test]
    fn a_row_that_ended_stays_until_another_takes_its_place() {
        let mut held = open(&[("a", Working), ("b", Working), ("c", Working)]);
        held.settle(now(&[("b", Ended), ("a", Working), ("c", Working)]), false);
        assert_eq!(held.rows(), ["a", "b", "c"]);
        held.settle(now(&[("d", Working), ("b", Ended), ("a", Working), ("c", Working)]), false);
        assert_eq!(held.rows(), ["a", "d", "c"]);
        // One its box says nothing of any more has ended too.
        held.settle(now(&[("d", Working), ("c", Working), ("e", Working), ("f", Working)]), false);
        assert_eq!(held.rows(), ["e", "d", "c", "f"]);
    }

    #[test]
    fn nothing_new_comes_while_the_pointer_is_on_it() {
        let mut held = open(&[("a", Working)]);
        let more = || Now { sections: vec![Section::Outputs], sessions: vec![("b".into(), Waiting), ("a".into(), Working)], pictures: vec!["p".into()] };
        held.settle(more(), true);
        assert_eq!((held.rows(), held.pictures().len(), held.has(Section::Outputs)), (&["a".to_string()][..], 0, false));
        held.settle(more(), false);
        assert_eq!((held.rows(), held.pictures().len(), held.has(Section::Outputs)), (&["a".to_string(), "b".to_string()][..], 1, true));
    }

    #[test]
    fn a_full_card_makes_room_only_for_one_that_waits_on_you() {
        let full = [("a", Waiting), ("b", Working), ("c", Working), ("d", Working), ("e", Working)];
        let mut held = open(&full);
        let mut more = full.to_vec();
        more.push(("f", Working));
        held.settle(now(&more), false);
        assert_eq!(held.rows(), ["a", "b", "c", "d", "e"]);
        more.push(("g", Waiting));
        held.settle(now(&more), false);
        assert_eq!(held.rows(), ["a", "b", "c", "d", "g"]);
    }

    #[test]
    fn a_section_that_emptied_stays_until_the_card_is_opened_again() {
        let mut held = Held::default();
        held.settle(Now { sections: vec![Section::Processes], ..Default::default() }, false);
        held.settle(Now::default(), false);
        assert!(held.has(Section::Processes));
    }
}
