//! What a search found, as rows under headings: a copy taken once for what's typed, so nothing
//! that's read, renamed or finished meanwhile moves a row under the pointer. Only what comes later
//! for the same words is added, under what's there.

use std::ops::Range;

use kuvo_ui::IconName;

use crate::area::Area;

/// How many rows a heading has before "Show more", and after it (more are only counted: typing on
/// narrows them).
pub(super) const SHOWN: usize = 5;
pub(super) const MOST: usize = 50;

/// The headings, in the order they're in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Heading {
    Waiting,
    Been,
    GoTo,
    Bots,
    Places,
    Sessions,
    Queue,
    Said,
}

impl Heading {
    pub fn title(self) -> &'static str {
        match self {
            Heading::Waiting => "Waiting on you",
            Heading::Been => "Where you were",
            Heading::GoTo => "Go to",
            Heading::Bots => "Bots and group chats",
            Heading::Places => "Places",
            Heading::Sessions => "Sessions",
            Heading::Queue => "Work Queue",
            Heading::Said => "In conversations",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Heading::Waiting => "waiting",
            Heading::Been => "been",
            Heading::GoTo => "go-to",
            Heading::Bots => "bots",
            Heading::Places => "places",
            Heading::Sessions => "sessions",
            Heading::Queue => "queue",
            Heading::Said => "said",
        }
    }
}

/// What's before a row's words.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Face {
    Bot(String),
    GroupChat { id: String, places: Vec<crate::groups::avatars::Place> },
    /// The mark of the agent the session runs on, once it's known.
    Session(String),
    Icon(IconName),
}

/// What pressing a row opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Opens {
    /// A bot or a group chat, by its key in Bots.
    InBots(String),
    Session(String),
    Item(String),
    Area(Area),
    Setting(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Hit {
    pub title: String,
    pub line: Option<String>,
    /// At its end, faint; `named`: it's a name what's typed may be in, too (a project, a number).
    pub detail: String,
    pub named: bool,
    pub face: Face,
    pub opens: Opens,
}

impl Hit {
    /// What it goes by among the rows, and in tests.
    pub fn key(&self) -> String {
        match &self.opens {
            Opens::InBots(key) | Opens::Setting(key) => key.clone(),
            Opens::Session(id) => id.clone(),
            Opens::Item(id) => format!("item:{id}"),
            Opens::Area(area) => format!("area:{}", area.slug()),
        }
    }
}

/// One heading's rows. `found`: how many there are, those its box only counted too.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Section {
    pub heading: Heading,
    pub hits: Vec<Hit>,
    pub found: usize,
    pub opened: bool,
}

/// A line of the list, as it's drawn and walked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Row<'a> {
    Hit(Heading, &'a Hit),
    /// "Show 12 more", under its heading's rows.
    More(Heading, usize),
    /// How many more there are than it shows (none: the box says only that there may be): not walked.
    Beyond(Heading, Option<usize>),
}

impl Row<'_> {
    pub fn heading(&self) -> Heading {
        match self {
            Row::Hit(heading, _) | Row::More(heading, _) | Row::Beyond(heading, _) => *heading,
        }
    }

    pub fn key(&self) -> String {
        match self {
            // (One bot may wait on you and be where you were; one session, named and quoted.)
            Row::Hit(heading, hit) => format!("{}/{}", heading.slug(), hit.key()),
            Row::More(heading, _) => format!("{}/more", heading.slug()),
            Row::Beyond(heading, _) => format!("{}/beyond", heading.slug()),
        }
    }

    pub fn is_walked(&self) -> bool {
        !matches!(self, Row::Beyond(..))
    }
}

/// The sections, in order; a heading with nothing under it isn't there.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Results(pub Vec<Section>);

impl Results {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Puts `hits` under `heading`, after those there; `beyond`, how many more there are than those.
    pub fn add(&mut self, heading: Heading, hits: Vec<Hit>, beyond: usize) {
        if hits.is_empty() {
            return;
        }
        let ix = self.0.iter().position(|section| section.heading == heading).unwrap_or_else(|| {
            self.0.push(Section { heading, hits: Vec::new(), found: 0, opened: false });
            self.0.len() - 1
        });
        let section = &mut self.0[ix];
        let before = section.hits.len();
        for hit in hits {
            if !section.hits.iter().any(|there| there.opens == hit.opens) {
                section.hits.push(hit);
            }
        }
        section.found += section.hits.len() - before + beyond;
    }

    pub fn has(&self, opens: &Opens) -> bool {
        self.0.iter().flat_map(|section| &section.hits).any(|hit| hit.opens == *opens)
    }

    /// Takes out what's gone since it was found.
    pub fn remove(&mut self, opens: &Opens) {
        for section in &mut self.0 {
            let before = section.hits.len();
            section.hits.retain(|hit| hit.opens != *opens);
            section.found -= before - section.hits.len();
        }
        self.0.retain(|section| !section.hits.is_empty());
    }

    pub fn open(&mut self, heading: Heading) {
        if let Some(section) = self.0.iter_mut().find(|section| section.heading == heading) {
            section.opened = true;
        }
    }

    pub fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        for section in &self.0 {
            let shown = if section.opened { MOST } else { SHOWN };
            // (One more is shown rather than counted: it takes the same room.)
            let shown = if section.found == shown + 1 && section.hits.len() > shown { shown + 1 } else { shown };
            rows.extend(section.hits.iter().take(shown).map(|hit| Row::Hit(section.heading, hit)));
            let left = section.found - section.hits.len().min(shown);
            if !section.opened && section.hits.len() > shown {
                rows.push(Row::More(section.heading, left));
            } else if left > 0 {
                rows.push(Row::Beyond(section.heading, Some(left)));
            } else if section.heading == Heading::Said && section.hits.len() >= MOST {
                rows.push(Row::Beyond(section.heading, None));
            }
        }
        rows
    }
}

/// Where `query` (any case) is in `text`.
pub(super) fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let query: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if query.is_empty() {
        return Vec::new();
    }
    // (Each lowercase letter with where the letter it's from starts and ends: "İ" is two of them.)
    let letters: Vec<(char, usize, usize)> =
        text.char_indices().flat_map(|(at, letter)| letter.to_lowercase().map(move |lower| (lower, at, at + letter.len_utf8()))).collect();
    let mut found = Vec::new();
    let mut from = 0;
    while from + query.len() <= letters.len() {
        let window = &letters[from..from + query.len()];
        if window.iter().map(|(letter, ..)| letter).eq(&query) {
            found.push(window[0].1..window[query.len() - 1].2);
            from += query.len();
        } else {
            from += 1;
        }
    }
    found
}

/// What of `text` a row has bold: `query`, or each of its words where they aren't together (the
/// Work Queue finds them apart).
pub(super) fn bold(text: &str, query: &str) -> Vec<Range<usize>> {
    let together = matches(text, query);
    if !together.is_empty() {
        return together;
    }
    let mut found: Vec<Range<usize>> = query.split_whitespace().flat_map(|word| matches(text, word)).collect();
    found.sort_by_key(|range| (range.start, range.end));
    found.dedup_by(|next, before| {
        let meets = next.start <= before.end;
        if meets {
            before.end = before.end.max(next.end);
        }
        meets
    });
    found
}

/// How well `name` answers `query`, best first; none where it doesn't have it.
pub(super) fn rank(name: &str, query: &str) -> Option<u8> {
    let first = matches(name, query).into_iter().next()?;
    Some(match first {
        Range { start: 0, end } if end == name.len() => 0,
        Range { start: 0, .. } => 1,
        Range { start, .. } if name[..start].ends_with(|before: char| !before.is_alphanumeric()) => 2,
        _ => 3,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(id: &str) -> Hit {
        Hit { title: id.into(), line: None, detail: String::new(), named: false, face: Face::Session(id.into()), opens: Opens::Session(id.into()) }
    }

    fn keys(results: &Results) -> Vec<String> {
        results.rows().iter().map(Row::key).collect()
    }

    #[test]
    fn what_was_typed_is_found_whatever_its_case_and_letters() {
        assert_eq!(matches("Unpin the pins", "PIN"), [2..5, 10..13]);
        assert_eq!(matches("İstanbul ist", "ist"), [10..13]);
        assert_eq!(matches("Größe", "ÖSSE".replace("SS", "ß").as_str()), [2..7]);
        assert!(matches("anything", "  ").is_empty() && matches("pi", "pin").is_empty());
        assert_eq!(bold("Reword the fossil page", "page reword"), [0..6, 18..22]);
        assert_eq!(bold("Fossil page, page fossil", "fossil page"), [0..11]);
        assert_eq!(bold("Launching", "launch chin"), [0..8]);
        assert_eq!((rank("Pin", "pin"), rank("Pinned", "pin"), rank("A pin", "pin"), rank("Unpin", "pin"), rank("Kuvo", "pin")), (Some(0), Some(1), Some(2), Some(3), None));
    }

    #[test]
    fn what_comes_later_goes_under_what_is_shown() {
        let mut results = Results::default();
        results.add(Heading::Sessions, vec![hit("a"), hit("b")], 0);
        let before = keys(&results);
        results.add(Heading::Sessions, vec![hit("b"), hit("c")], 0);
        results.add(Heading::Queue, vec![hit("i")], 0);
        assert_eq!(keys(&results)[..2], before[..]);
        assert_eq!(keys(&results), ["sessions/a", "sessions/b", "sessions/c", "queue/i"]);
        results.remove(&Opens::Session("i".into()));
        assert_eq!(keys(&results), ["sessions/a", "sessions/b", "sessions/c"]);
    }

    #[test]
    fn hundreds_are_counted_and_opened_in_place() {
        let mut results = Results::default();
        results.add(Heading::Sessions, (0..60).map(|n| hit(&n.to_string())).collect(), 340);
        assert_eq!(results.rows().len(), SHOWN + 1);
        assert_eq!(results.rows().last(), Some(&Row::More(Heading::Sessions, 395)));
        results.open(Heading::Sessions);
        assert_eq!(results.rows().len(), MOST + 1);
        assert_eq!(results.rows().last(), Some(&Row::Beyond(Heading::Sessions, Some(350))));
        assert!(!results.rows().last().unwrap().is_walked());

        // One more than fits is simply shown.
        let mut results = Results::default();
        results.add(Heading::Queue, (0..=SHOWN).map(|n| hit(&n.to_string())).collect(), 0);
        assert_eq!(results.rows().len(), SHOWN + 1);
        assert!(results.rows().iter().all(|row| matches!(row, Row::Hit(..))));
    }
}
