//! Summarize the signed release seen by the computers list and keep its settlement time.

use std::{collections::BTreeSet, path::PathBuf};

use kuvo_keeper::fleet::Candidate;
use kuvo_protocol::{
    display_words::listed,
    json::Nullable,
    routes::types::{
        GetKuvoComputersStatus200FleetUpdate as Summary,
        GetKuvoComputersStatus200FleetUpdatePhase as Phase,
        GetKuvoComputersStatus200FleetUpdateWaiting as Waiting,
        GetKuvoComputersStatus200FleetUpdateStage as Stage, PostKuvoUpdateRetryStatus202 as Row,
        PostKuvoUpdateRetryStatus202ObjectState as State,
    },
};
use kuvo_store::{files, home::Home};
use serde::{Deserialize, Serialize};

use kuvo_protocol::update_menu::{covers, short};

const SETTLED_SHOWN: i64 = 600_000;
/// Waiting on computers that are off this long, the update shows as waiting, still, not at work.
const STILL_AFTER: i64 = 60_000;

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observation {
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<i64>,
}

pub(super) struct History {
    path: PathBuf,
    observed: Option<Observation>,
    /// The release the rest are up to date on while computers that are off wait, and since when.
    waiting: Option<(String, i64)>,
}

impl History {
    pub(super) fn load(home: &Home) -> Self {
        let path = home.run().join("fleet-finished.json");
        let observed = files::read(&path)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            path,
            observed,
            waiting: None,
        }
    }

    pub(super) fn summarize<'a>(
        &mut self,
        release: &Candidate,
        target_sha256: Option<String>,
        rows: impl IntoIterator<Item = (&'a str, &'a Row)>,
        now: i64,
    ) -> Summary {
        let mut counts = Counts::default();
        for (name, row) in rows {
            counts.include(name, row, release.version());
        }
        let phase = counts.phase();
        let warning = !counts.fixable.is_empty();
        let shown = self.shown(release.version(), phase, warning, now);
        let (title, detail) = counts.words(short(release.version()), phase);
        let note = counts.note(detail.as_deref());
        let waiting = self.waiting(release.version(), &counts, phase, warning, now);
        let stage = counts.stage();
        Summary {
            target: release.version().into(),
            target_sha256,
            done: (counts.done + counts.ready.len()).into(),
            updating: (counts.preparing.len() + counts.switching.len()).into(),
            behind: (counts.behind.len() + counts.unconfirmed.len() + counts.off.len()).into(),
            failed: counts.failed.into(),
            shown: Some(shown),
            phase,
            stage,
            title: Some(title),
            // (Some are behind with nothing under way: no update to show, but said where it's asked.)
            detail: detail.filter(|_| shown || stage == Stage::Behind),
            note: note.filter(|_| shown),
            waiting: waiting.filter(|_| shown),
            warning: Some(warning),
            dismissed: false,
            failures: vec![],
        }
    }

    fn shown(&mut self, target: &str, phase: Option<Phase>, warning: bool, now: i64) -> bool {
        if warning
            || matches!(
                phase,
                Some(Phase::GettingReady | Phase::Ready | Phase::Switching)
            )
        {
            self.remember(Observation {
                target: target.into(),
                finished_at: None,
            });
            return true;
        }
        let Some(observed) = self.observed.as_ref().filter(|seen| seen.target == target) else {
            return false;
        };
        if !matches!(phase, Some(Phase::Waiting | Phase::Done)) {
            return false;
        }
        if let Some(at) = observed.finished_at {
            return now.saturating_sub(at) < SETTLED_SHOWN;
        }
        self.remember(Observation {
            target: target.into(),
            finished_at: Some(now),
        });
        true
    }

    /// Where the rest are up to date and only computers that are off are left: which, since when
    /// (kept while it lasts), and from when it shows as waiting, still.
    fn waiting(
        &mut self,
        target: &str,
        counts: &Counts,
        phase: Option<Phase>,
        warning: bool,
        now: i64,
    ) -> Option<Waiting> {
        if warning || phase != Some(Phase::Waiting) || counts.off.is_empty() {
            self.waiting = None;
            return None;
        }
        let since = match &self.waiting {
            Some((kept, since)) if kept == target => *since,
            _ => {
                self.waiting = Some((target.into(), now));
                now
            }
        };
        Some(Waiting {
            computers: counts.off.iter().map(|name| (*name).to_owned()).collect(),
            since: since.into(),
            still: since.saturating_add(STILL_AFTER).into(),
        })
    }

    fn remember(&mut self, observed: Observation) {
        if self.observed.as_ref() == Some(&observed) {
            return;
        }
        if serde_json::to_vec(&observed)
            .is_ok_and(|bytes| files::write_secret(&self.path, &bytes).is_ok())
        {
            self.observed = Some(observed);
        }
    }
}

/// Where each computer is, by name. Only `preparing` and `switching` are updating: they say so
/// themselves.
#[derive(Default)]
struct Counts<'a> {
    done: usize,
    ready: Vec<&'a str>,
    switching: Vec<&'a str>,
    preparing: Vec<&'a str>,
    /// On an older version with nothing under way, and which.
    behind: Vec<(&'a str, &'a str)>,
    /// Which build it runs isn't known.
    unconfirmed: Vec<&'a str>,
    failed: usize,
    off: Vec<&'a str>,
    fixable: Vec<(&'a str, &'a str)>,
}

impl<'a> Counts<'a> {
    fn include(&mut self, name: &'a str, row: &'a Row, target: &str) {
        match row {
            Row::UpToDate(_) => self.done += 1,
            Row::Updating(_) => self.switching.push(name),
            Row::Cannot(row) => {
                self.failed += 1;
                if row.fixable {
                    self.fixable.push((name, &row.reason));
                }
            }
            Row::Object(row) => match row.state {
                State::Ready => self.ready.push(name),
                State::GettingReady => self.preparing.push(name),
                State::Off => self.off.push(name),
            },
            Row::Behind(row) => match &row.current {
                Nullable::Value(version) if !covers(version, target) => self.behind.push((name, version)),
                _ => self.unconfirmed.push(name),
            },
            Row::Failed(_) => self.failed += 1,
        }
    }

    /// The quiet line a list of the computers draws under the title: where one can't update, how
    /// the rest stand (its reason is said under its row); else the summary's own line.
    fn note(&self, detail: Option<&str>) -> Option<String> {
        if self.fixable.is_empty() {
            return detail.map(str::to_owned);
        }
        Some(format!("{} of {} up to date.", self.done, self.total()))
    }

    fn total(&self) -> usize {
        self.done + self.ready.len() + self.switching.len() + self.preparing.len() + self.behind.len()
            + self.unconfirmed.len() + self.failed + self.off.len()
    }

    /// None where nothing is under way and some are behind: that's no phase of an update.
    fn phase(&self) -> Option<Phase> {
        if !self.switching.is_empty() {
            Some(Phase::Switching)
        } else if !self.preparing.is_empty() {
            Some(Phase::GettingReady)
        } else if !self.ready.is_empty() {
            Some(Phase::Ready)
        } else if self.done == 0 || !self.behind.is_empty() || !self.unconfirmed.is_empty() {
            None
        } else if self.done == self.total() {
            Some(Phase::Done)
        } else {
            Some(Phase::Waiting)
        }
    }

    fn stage(&self) -> Stage {
        if !self.fixable.is_empty() {
            return Stage::Failed;
        }
        match self.phase() {
            Some(Phase::Switching) => Stage::Switching,
            Some(Phase::GettingReady) => Stage::Downloading,
            Some(Phase::Ready) => Stage::Waiting,
            Some(Phase::Done | Phase::Waiting) => Stage::Finished,
            None if self.behind.is_empty() && self.unconfirmed.is_empty() => Stage::Finished,
            None => Stage::Behind,
        }
    }

    fn words(&self, version: &str, phase: Option<Phase>) -> (String, Option<String>) {
        if let Some((name, reason)) = self.fixable.first() {
            let title = match self.fixable.len() {
                1 => format!("{name} can’t update to {version}"),
                count => format!("{count} computers can’t update to {version}"),
            };
            return (title, Some(format!("{name}: {reason}")));
        }
        let total = self.total();
        let title = match phase {
            Some(Phase::GettingReady) => format!("Preparing {version}"),
            Some(Phase::Ready) => format!("Prepared {version} · {} of {total}", self.ready.len()),
            Some(Phase::Switching) => format!("Switching to {version} · {} of {total} done", self.done),
            Some(Phase::Done) if total == 1 => format!("Up to date on {version}"),
            Some(Phase::Done) => format!("All {total} on {version}"),
            Some(Phase::Waiting) | None => format!("{version} · {} of {total} up to date", self.done),
        };
        (title, self.stands())
    }

    /// Each computer that isn't up to date, by how it stands, as the update menu says it of one.
    fn stands(&self) -> Option<String> {
        let mut said = Vec::new();
        let mut say = |names: &[&str], one: &str, more: &str| match names.len() {
            0 => {}
            1 => said.push(format!("{} {one}", names[0])),
            2..=3 => said.push(format!("{} {more}", listed(names))),
            count => said.push(format!("{count} computers {more}")),
        };
        say(&self.switching, "is switching versions.", "are switching versions.");
        say(&self.preparing, "is preparing the update.", "are preparing the update.");
        say(&self.ready, "has prepared the update and is waiting to switch.", "have prepared the update and are waiting to switch.");
        let runs: BTreeSet<&str> = self.behind.iter().map(|(_, version)| *version).collect();
        let (one, more) = match runs.first() {
            Some(version) if runs.len() == 1 => (format!("still runs {}.", short(version)), format!("still run {}.", short(version))),
            _ => (String::new(), "still run older versions.".into()),
        };
        say(&self.behind.iter().map(|(name, _)| *name).collect::<Vec<_>>(), &one, &more);
        say(&self.unconfirmed, "hasn’t confirmed its running version.", "haven’t confirmed their running versions.");
        say(&self.off, "updates when it’s back.", "update when they’re back.");
        (!said.is_empty()).then(|| said.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_on_a_computer_thats_off_turns_still_after_a_minute_from_when_it_began() {
        let mut history = History {
            path: PathBuf::new(),
            observed: None,
            waiting: None,
        };
        let waiting = Counts {
            done: 2,
            off: vec!["lokum"],
            ..Counts::default()
        };
        let at = 1_794_916_800_000;
        let first = history.waiting("0.8.0-beta.42", &waiting, waiting.phase(), false, at).expect("waiting");
        assert_eq!(first.computers, ["lokum"]);
        assert_eq!((first.since.as_i64(), first.still.as_i64()), (Some(at), Some(at + 60_000)));
        // (Asked again later, it's waited since then.)
        let later = history.waiting("0.8.0-beta.42", &waiting, waiting.phase(), false, at + 90_000).unwrap();
        assert_eq!(later.since.as_i64(), Some(at));
        // Not waiting (one is still getting ready, or one can't update): none, and it starts over.
        let preparing = Counts {
            done: 1,
            preparing: vec!["ci"],
            off: vec!["lokum"],
            ..Counts::default()
        };
        assert!(history.waiting("0.8.0-beta.42", &preparing, preparing.phase(), false, at + 100_000).is_none());
        assert!(history.waiting("0.8.0-beta.42", &waiting, waiting.phase(), true, at + 100_000).is_none());
        let again = history.waiting("0.8.0-beta.42", &waiting, waiting.phase(), false, at + 200_000).unwrap();
        assert_eq!(again.since.as_i64(), Some(at + 200_000));
    }

    #[test]
    fn under_a_warning_the_quiet_line_says_how_the_rest_stand() {
        let counts = Counts {
            done: 2,
            failed: 1,
            fixable: vec![("lokum", "There isn’t room.")],
            ..Counts::default()
        };
        let (title, detail) = counts.words("beta.42", counts.phase());
        assert_eq!(title, "lokum can’t update to beta.42");
        assert_eq!(detail.as_deref(), Some("lokum: There isn’t room."));
        assert_eq!(counts.note(detail.as_deref()).as_deref(), Some("2 of 3 up to date."));

        let waiting = Counts {
            done: 2,
            off: vec!["lokum"],
            ..Counts::default()
        };
        let (title, detail) = waiting.words("beta.42", waiting.phase());
        assert_eq!(title, "beta.42 · 2 of 3 up to date");
        assert_eq!(waiting.note(detail.as_deref()), detail, "else the summary's own line");
        assert_eq!(detail.as_deref(), Some("lokum updates when it’s back."));
    }
    /// A user's screenshot: "Getting ready…" and "5 still to switch" with nothing under way.
    #[test]
    fn only_computers_that_say_so_count_as_updating() {
        let behind = || Counts {
            done: 1,
            behind: vec![("lab", "0.8.0-beta.100"), ("ci", "0.8.0-beta.100")],
            ..Counts::default()
        };
        assert_eq!((behind().phase(), behind().stage()), (None, Stage::Behind));
        let preparing = Counts { preparing: vec!["mini"], ..behind() };
        assert_eq!((preparing.phase(), preparing.stage()), (Some(Phase::GettingReady), Stage::Downloading));
        // Prepared, it waits for its moment: nothing is under way.
        let ready = Counts { ready: vec!["mini"], ..behind() };
        assert_eq!((ready.phase(), ready.stage()), (Some(Phase::Ready), Stage::Waiting));
        let switching = Counts { switching: vec!["studio"], ..preparing };
        assert_eq!((switching.phase(), switching.stage()), (Some(Phase::Switching), Stage::Switching));
        // One that hasn't said what it runs isn't said to be up to date, nor behind.
        let unconfirmed = Counts { done: 2, unconfirmed: vec!["new"], ..Counts::default() };
        assert_eq!((unconfirmed.phase(), unconfirmed.stage()), (None, Stage::Behind));
    }
}
