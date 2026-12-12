//! Summarize the signed release seen by the computers list and keep its settlement time.

use std::{collections::BTreeSet, path::PathBuf};

use kuvo_keeper::fleet::Candidate;
use kuvo_protocol::{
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

use super::progress::short;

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
            counts.include(name, row);
        }
        let phase = counts.phase();
        let warning = !counts.fixable.is_empty();
        let shown = self.shown(release.version(), phase, warning, now);
        let (title, detail) = counts.words(short(release.version()), phase);
        let note = counts.note(detail.as_deref());
        let waiting = self.waiting(release.version(), &counts, phase, warning, now);
        Summary {
            target: release.version().into(),
            target_sha256,
            done: (counts.done + counts.ready + counts.switching).into(),
            updating: counts.preparing.into(),
            behind: counts.off.len().into(),
            failed: counts.failed.into(),
            shown: Some(shown),
            phase,
            stage: counts.stage(),
            title: Some(title),
            detail: detail.filter(|_| shown),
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

#[derive(Default)]
struct Counts<'a> {
    done: usize,
    ready: usize,
    switching: usize,
    preparing: usize,
    failed: usize,
    off: Vec<&'a str>,
    fixable: Vec<(&'a str, &'a str)>,
    running: BTreeSet<Option<&'a str>>,
    still: BTreeSet<Option<&'a str>>,
}

impl<'a> Counts<'a> {
    fn include(&mut self, name: &'a str, row: &'a Row) {
        let (current, in_progress) = match row {
            Row::UpToDate(_) => {
                self.done += 1;
                return;
            }
            Row::Updating(row) => {
                self.switching += 1;
                (&row.current, true)
            }
            Row::Cannot(row) => {
                self.failed += 1;
                if row.fixable {
                    self.fixable.push((name, &row.reason));
                }
                (&row.current, false)
            }
            Row::Object(row) => {
                match row.state {
                    State::Ready => self.ready += 1,
                    State::GettingReady => self.preparing += 1,
                    State::Off => self.off.push(name),
                }
                (&row.current, row.state != State::Off)
            }
            Row::Behind(row) => (&row.current, false),
            Row::Failed(row) => (&row.current, false),
        };
        let current = match current {
            Nullable::Null(_) => None,
            Nullable::Value(version) => Some(version.as_str()),
        };
        self.still.insert(current);
        if in_progress {
            self.running.insert(current);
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
        self.done + self.ready + self.switching + self.preparing + self.failed + self.off.len()
    }

    fn phase(&self) -> Option<Phase> {
        let phase = match (self.done, self.switching, self.ready, self.preparing) {
            (0, 0, _, 1..) => Phase::GettingReady,
            (0, 0, 1.., _) => Phase::Ready,
            (_, 1.., _, _) | (1.., _, 1.., _) | (1.., _, _, 1..) => Phase::Switching,
            (0, _, _, _) => return None,
            (done, _, _, _) if done == self.total() => Phase::Done,
            _ => Phase::Waiting,
        };
        Some(phase)
    }

    fn stage(&self) -> Stage {
        match (
            self.fixable.len(),
            self.switching,
            self.preparing,
            self.ready,
        ) {
            (1.., _, _, _) => Stage::Failed,
            (0, 1.., _, _) => Stage::Switching,
            (0, 0, 1.., _) => Stage::Downloading,
            (0, 0, 0, 1..) => Stage::Waiting,
            _ => Stage::Finished,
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
        match phase {
            Some(Phase::GettingReady) => {
                let title = if self.ready > 0 {
                    format!("Getting {version} ready · {} of {total}", self.ready)
                } else {
                    format!("Getting {version} ready")
                };
                let detail = one_version(&self.running).map_or_else(
                    || "Your computers keep what they run meanwhile.".into(),
                    |current| format!("Your computers stay on {current} meanwhile."),
                );
                (title, Some(detail))
            }
            Some(Phase::Ready) => (
                format!("Prepared {version} · {} of {total}", self.ready),
                Some("Each computer switches when it can.".into()),
            ),
            Some(Phase::Switching) => {
                let remaining = total - self.done;
                // (Not "still on" the version they're switching to: those run another build of it.)
                let detail = one_version(&self.still)
                    .filter(|current| *current != version)
                    .map_or_else(
                        || format!("{remaining} still to switch."),
                        |current| format!("{remaining} still on {current}."),
                    );
                (
                    format!("Switching to {version} · {} of {total} done", self.done),
                    Some(detail),
                )
            }
            Some(Phase::Done) => {
                let title = if total == 1 {
                    format!("Up to date on {version}")
                } else {
                    format!("All {total} on {version}")
                };
                (title, None)
            }
            _ => {
                let detail = match self.off.as_slice() {
                    [] => None,
                    [name] => Some(format!("{name} updates when it’s back.")),
                    off => Some(format!("{} computers update when they’re back.", off.len())),
                };
                (
                    format!("{version} · {} of {total} up to date", self.done),
                    detail,
                )
            }
        }
    }
}

fn one_version<'a>(versions: &BTreeSet<Option<&'a str>>) -> Option<&'a str> {
    if versions.len() != 1 {
        return None;
    }
    versions.first().copied().flatten().map(short)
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
            preparing: 1,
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
}
