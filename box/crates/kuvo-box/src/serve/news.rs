//! What's new in each version, from the changelog (`kuvo_protocol::news`), and when that's worth a
//! word by itself: a page where things moved, a note where something is new, and
//! nothing after fixes alone or for someone new to Kuvo.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use kuvo_protocol::news::{Base, Due, Release, base, named, releases};
use kuvo_store::{files, home::Home};
use serde::{Deserialize, Serialize};

/// The changelog from the newest version down to 0.8.0 (build.rs).
const CHANGELOG: &str = include_str!(concat!(env!("OUT_DIR"), "/news.md"));
/// The version What's New was last shown for, or taken as seen.
const SEEN: &str = "whats-new.json";
/// As many new things as a note names.
const MOST_NAMED: usize = 2;

fn due(unseen: &[&Release]) -> Option<Due> {
    let newest = unseen.iter().find(|release| release.tells())?;
    let page = unseen.iter().any(|release| release.big());
    let words = if page {
        "some things have a new place".into()
    } else {
        let titles: Vec<&str> = unseen.iter().flat_map(|release| &release.new).map(|new| new.title.as_str()).collect();
        let named = titles.iter().take(MOST_NAMED).copied().collect::<Vec<_>>().join(", ");
        match titles.len().saturating_sub(MOST_NAMED) {
            0 => named,
            more => format!("{named} and {more} more"),
        }
    };
    Some(Due { page, note: format!("New in Kuvo {}: {words}", newest.version) })
}

/// The version What's New was last shown for. Releases before 0.8.0 also kept a `notes` print.
#[derive(Serialize, Deserialize)]
struct Seen {
    seen: String,
}

/// How this computer's Kuvo came to the version it runs, for a home with no What's New record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// A fresh install: its first run is still to come, or under way now.
    FirstRun,
    /// From an earlier version: moved from Kuvo Code 0.7, or a release before What's New.
    Updated,
}

/// A home moved from 0.7 has the move's record, done, and its first run marked had by the move;
/// one an earlier release ran had its first run before this box started. A fresh install has
/// neither (its first run comes, or came, while this box runs).
fn arrival(home: &Home, started_ms: u64) -> io::Result<Arrival> {
    if kuvo_move::rehome_status(home)["state"] == "done" {
        return Ok(Arrival::Updated);
    }
    let Some(bytes) = files::read(&home.run().join("welcomed.json"))? else { return Ok(Arrival::FirstRun) };
    let welcomed: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let earlier = welcomed["moved"] == true || welcomed["at"].as_u64().is_none_or(|at| at < started_ms);
    Ok(if earlier { Arrival::Updated } else { Arrival::FirstRun })
}

/// What What's New shows to an app now.
#[derive(Debug, Default, PartialEq)]
pub struct Shown {
    /// What's in the version this computer runs and those before it, newest first.
    pub releases: Vec<Release>,
    /// The version this computer had, where the page marks it: more than one came since.
    pub had: Option<String>,
    pub due: Option<Due>,
}

/// Who asks: a look says what's due, a claim is the one app that tells it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Look,
    Claim,
}

pub struct News {
    home: Home,
    /// When this box started, ms since 1970: a first run had before it was an earlier version's.
    started_ms: u64,
    releases: Vec<Release>,
    /// The version before this one, from when its What's New was told until this box ends. Held
    /// while a question is answered, so of two windows only one is told.
    had: Mutex<Option<Base>>,
}

impl News {
    pub fn new(home: Home, started_ms: u64) -> Self {
        Self { home, started_ms, releases: releases(CHANGELOG), had: Mutex::new(None) }
    }

    fn file(&self) -> PathBuf {
        self.home.settings().join(SEEN)
    }

    /// What's New for an app of version `app`, on a computer that runs `version` (none for a build
    /// that isn't a release, which is never told anything by itself).
    pub fn shown(&self, version: Option<&str>, app: Option<&str>, ask: Ask) -> Shown {
        let Some((version, running)) = version.and_then(|version| Some((version, base(version)?))) else {
            return Shown { releases: self.releases.clone(), ..Shown::default() };
        };
        let mut had = self.had.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let due = self.due(version, running, app, ask, &mut had).unwrap_or_else(|error| {
            eprintln!("What's New can't tell whether it was shown: {error}");
            None
        });
        let releases: Vec<Release> = self.releases.iter().filter(|release| release.base() <= running).cloned().collect();
        let had = had.filter(|had| {
            releases.iter().filter(|release| release.base() > *had).count() > 1 && releases.iter().any(|release| release.base() <= *had)
        });
        Shown { releases, had: had.map(named), due }
    }

    fn due(&self, version: &str, running: Base, app: Option<&str>, ask: Ask, had: &mut Option<Base>) -> io::Result<Option<Due>> {
        let file = self.file();
        let seen = match files::read(&file)? {
            Some(bytes) => match serde_json::from_slice::<Seen>(&bytes).ok().and_then(|seen| base(&seen.seen)) {
                Some(seen) => Some(seen),
                // Damaged: nothing is known of what was seen, so nothing is said.
                None => return mark(&file, version).map(|()| None),
            },
            None if arrival(&self.home, self.started_ms)? == Arrival::FirstRun => return mark(&file, version).map(|()| None),
            None => None,
        };
        // (Seen here, or by a newer version this computer went back from.)
        if seen.is_some_and(|seen| seen >= running) {
            return Ok(None);
        }
        // An app of another version is about to be replaced, or this computer is: it's told then.
        // So it is where this computer waits to switch to a newer release with the others.
        if app.and_then(base) != Some(running) || kuvo_keeper::update_status::switch_waiting(&self.home, version)?.is_some() {
            return Ok(None);
        }
        let unseen: Vec<&Release> = self
            .releases
            .iter()
            .filter(|release| release.base() <= running && seen.is_none_or(|seen| release.base() > seen))
            .collect();
        let due = due(&unseen);
        *had = seen;
        if due.is_none() || ask == Ask::Claim {
            mark(&file, version)?;
        }
        Ok(due)
    }
}

fn mark(file: &Path, version: &str) -> io::Result<()> {
    files::write_atomic(file, &serde_json::to_vec(&Seen { seen: version.to_owned() })?)
}

/// Another computer of the setup, as this one last heard it.
pub struct Other<'a> {
    pub name: &'a str,
    pub version: Option<&'a str>,
    /// Whether it answers now: else its version is the one it had then.
    pub connected: bool,
}

/// Which computers don't have this one's version yet, in a sentence.
pub fn behind(running: Option<&str>, others: &[Other]) -> Option<String> {
    let running = base(running?)?;
    let behind: Vec<(&Other, String)> = others
        .iter()
        .filter_map(|other| base(other.version?).filter(|has| *has < running).map(|has| (other, named(has))))
        .collect();
    match behind.as_slice() {
        [] => None,
        [(other, has)] if other.connected => Some(format!("{} still has {has}. What’s new works there once it has updated.", other.name)),
        [(other, has)] => Some(format!("{} had {has} when it was last connected. What’s new works there once it has updated.", other.name)),
        several => {
            let each: Vec<String> = several
                .iter()
                .map(|(other, has)| format!("{} ({has}{})", other.name, if other.connected { "" } else { " when last connected" }))
                .collect();
            Some(format!("Not on {} yet: {}. What’s new works there once they have updated.", named(running), each.join(", ")))
        }
    }
}

#[cfg(test)]
#[path = "news_tests.rs"]
mod tests;
