//! The computers list measures each computer against its own pack in the signed release.

use kuvo_keeper::fleet::Candidate;
use kuvo_peers::{
    directory::{CannotUpdate, PreparedRelease, UpdateFacts, UpdaterFacts},
    reach::{SWITCH_GRACE, UpdatePresence},
};
use kuvo_protocol::{
    json::{Null, Nullable},
    routes::types::{
        PostKuvoUpdateRetryStatus202 as FleetRow,
        PostKuvoUpdateRetryStatus202Behind as BehindRow,
        PostKuvoUpdateRetryStatus202BehindState as BehindState,
        PostKuvoUpdateRetryStatus202Object as ProgressRow,
        PostKuvoUpdateRetryStatus202ObjectState as ProgressState,
        PostKuvoUpdateRetryStatus202UpToDate as CurrentRow,
        PostKuvoUpdateRetryStatus202UpToDateLine as Line,
        PostKuvoUpdateRetryStatus202UpToDateLinePhase as Phase,
        PostKuvoUpdateRetryStatus202UpToDateLineTone as Tone,
        PostKuvoUpdateRetryStatus202UpToDateState as CurrentState,
        PostKuvoUpdateRetryStatus202Updating as SwitchingRow,
        PostKuvoUpdateRetryStatus202UpdatingStage as SwitchingStage,
        PostKuvoUpdateRetryStatus202UpdatingState as SwitchingState,
    },
};
use serde_json::Number;

use super::retry;

/// How far a computer is with `release`, by what it said itself. One that runs an older version and
/// says nothing of an update under way is only behind (`FleetRow::Behind`), never getting ready.
pub(super) fn row(
    release: &Candidate,
    facts: Option<&UpdateFacts>,
    presence: UpdatePresence,
    rental: bool,
    now: i64,
) -> FleetRow {
    let empty = UpdateFacts::default();
    let facts = facts.unwrap_or(&empty);
    let version = release.version();
    let digest = facts
        .release_target
        .as_deref()
        .and_then(|target| release.pack_digest(target));
    let current = facts.kuvo.as_deref();
    // (By the build each runs: a TypeScript box on the compatibility step names this version too.)
    // COMPAT(2027-03-11): A rental without an updater announced only its installed
    // version. Its installer checked the signed pack. Remove once all rentals
    // announce the target and digest. Never relax the check for a bridge.
    let version_only_rental = rental
        && current == Some(version)
        && facts.release_target.is_none()
        && facts.installed_sha256.is_none();
    let build = kuvo_protocol::update_menu::ListedBuild {
        current,
        current_sha256: facts.installed_sha256.as_deref(),
        target_sha256: digest,
    };
    let up_to_date = version_only_rental || release.runs_on(
        current,
        facts.release_target.as_deref(),
        facts.installed_sha256.as_deref(),
    );
    let matches = |prepared: &PreparedRelease| {
        prepared.version == version && Some(prepared.sha256.as_str()) == digest
    };
    let ready = facts.staged.as_ref().is_some_and(matches);
    let switching = facts.switching.as_ref().is_some_and(matches);
    // (Its own feed can have another version than this computer's: that one is prepared all the same.)
    let another = |prepared: &PreparedRelease| prepared.version != version;
    let prepared = ready || facts.staged.as_ref().is_some_and(another);
    let updater = facts.updater.as_ref();
    let phase = match presence.away_for {
        Some(age) if !up_to_date && (ready || switching) && age < SWITCH_GRACE => Some(Phase::Switching),
        // Once reach says a computer is away, it is not preparing. Only a
        // matching readiness/switch receipt warrants the switch grace.
        Some(_) => Some(Phase::Off),
        _ if up_to_date => Some(Phase::Done),
        _ if switching || facts.switching.as_ref().is_some_and(another) => Some(Phase::Switching),
        _ => {
            if let Some(failure) = retry::signed_failure(facts, release) {
                return failure.row(
                    facts.kuvo.clone(),
                    facts.installed_sha256.clone(),
                    false,
                );
            }
            if prepared {
                Some(if updater.is_some_and(UpdaterFacts::installing) { Phase::Switching } else { Phase::Ready })
            } else if let Some(expected) = build.mismatch(version) {
                return CannotUpdate {
                    release: PreparedRelease {
                        version: version.into(),
                        sha256: expected.into(),
                    },
                    reason: kuvo_protocol::update_menu::DIFFERENT_BUILD.into(),
                    fixable: false,
                    refused: false,
                }.row(facts.kuvo.clone(), facts.installed_sha256.clone(), false);
            } else {
                updater.is_some_and(UpdaterFacts::under_way).then_some(Phase::GettingReady)
            }
        }
    };
    let seen = if phase == Some(Phase::Off) {
        presence.heard
    } else {
        None
    };
    let progress = facts
        .receiving
        .as_ref()
        .filter(|progress| phase == Some(Phase::GettingReady) && matches(&progress.release))
        .and_then(|progress| progress.fill.as_f64())
        .map(|fill| fill.clamp(0.0, 1.0));
    let line = line(phase, current, version, seen, now, progress);
    let fill = line.fill.clone();
    let line = Some(line);

    // These protocol variants share the same release and line fields.
    macro_rules! wire_row {
        ($row:ident, $state:expr $(, $field:ident: $value:expr)* $(,)?) => {
            $row {
                can_retry: false,
                current: current.map_or(Nullable::Null(Null), |current| Nullable::Value(current.into())),
                current_sha256: facts.installed_sha256.clone(),
                fill,
                last_failure_at: None,
                line,
                requires_update: None,
                seen: seen.map(Into::into),
                state: $state,
                target: version.into(),
                target_sha256: digest.map(str::to_owned),
                $($field: $value,)*
            }
        };
    }
    match phase {
        None => FleetRow::Behind(wire_row!(BehindRow, BehindState::Behind, reason: None)),
        Some(Phase::Done) => FleetRow::UpToDate(wire_row!(CurrentRow, CurrentState::UpToDate)),
        Some(Phase::Switching) => FleetRow::Updating(wire_row!(
            SwitchingRow,
            SwitchingState::Updating,
            stage: SwitchingStage::Switching,
            running_turns: None,
        )),
        Some(Phase::Ready) => FleetRow::Object(wire_row!(ProgressRow, ProgressState::Ready)),
        Some(Phase::Off) => FleetRow::Object(wire_row!(ProgressRow, ProgressState::Off)),
        Some(Phase::GettingReady) => {
            FleetRow::Object(wire_row!(ProgressRow, ProgressState::GettingReady))
        }
    }
}

/// `phase`: none where it's only behind. What it says of its updater is put in as the list is asked
/// for, with how long ago that was (`kuvo_peers`' `computer_words`).
fn line(
    phase: Option<Phase>,
    current: Option<&str>,
    target: &str,
    seen: Option<i64>,
    now: i64,
    fill: Option<f64>,
) -> Line {
    // (Its words, and the few at the right of a list of the computers.)
    let (words, brief, tone) = match phase {
        None => {
            let runs = current.map_or("Version unknown", short).to_owned();
            (runs.clone(), runs, Tone::Off)
        }
        Some(Phase::Done) => (
            format!("{} · Up to date", short(current.unwrap_or(target))),
            "Up to date".into(),
            Tone::Done,
        ),
        Some(Phase::Ready) => (format!("Prepared for {}", short(target)), "Prepared".into(), Tone::Working),
        Some(Phase::Switching) => (
            format!("Switching to {}…", short(target)),
            "Switching…".into(),
            Tone::Working,
        ),
        Some(Phase::GettingReady) => {
            // (As the update menu says it.)
            let words: String = match fill {
                Some(fill) if fill >= 1.0 => "Downloaded".into(),
                Some(fill) => format!("Downloading {:.0}%", (fill * 100.0).floor()),
                None => "Preparing…".into(),
            };
            (words.clone(), words, Tone::Working)
        }
        Some(Phase::Off) => {
            let words = off_words(current, seen, now);
            // (Unheard from: that alone; else its version and when it was seen, as its words.)
            let brief = if seen.is_some() { words.clone() } else { "Can’t be reached".into() };
            (words, brief, Tone::Off)
        }
    };
    Line {
        words,
        tone,
        phase,
        fill: fill.and_then(Number::from_f64),
        short: None,
        brief: Some(brief),
    }
}

pub(super) use kuvo_protocol::update_menu::short;

fn off_words(current: Option<&str>, seen: Option<i64>, now: i64) -> String {
    let age = seen.map(|at| now.saturating_sub(at).max(0) / 60_000);
    let words = match age {
        None => "Can’t be reached: updates when it’s back".into(),
        Some(0) => "Seen just now".into(),
        Some(minutes @ 1..=59) => format!("Seen {minutes} min ago"),
        Some(minutes @ 60..=1439) => format!("Seen {}h ago", minutes / 60),
        Some(1440..=2879) => "Seen yesterday".into(),
        Some(minutes) => format!("Seen {} days ago", minutes / 1440),
    };
    match (current, age) {
        (Some(version), Some(_)) => format!("{} · s{}", short(version), &words[1..]),
        (Some(version), None) => format!("{} · {words}", short(version)),
        (None, _) => words,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_794_916_800_000;

    #[test]
    fn every_row_has_its_few_words_for_a_list_of_the_computers() {
        let brief = |phase, seen: Option<i64>, fill| {
            line(Some(phase), Some("0.8.0-beta.41"), "0.8.0-beta.42", seen, NOW, fill).brief
        };
        assert_eq!(brief(Phase::Done, None, None).as_deref(), Some("Up to date"));
        assert_eq!(brief(Phase::Ready, None, None).as_deref(), Some("Prepared"));
        assert_eq!(brief(Phase::Switching, None, None).as_deref(), Some("Switching…"));
        assert_eq!(brief(Phase::GettingReady, None, Some(0.62)).as_deref(), Some("Downloading 62%"));
        assert_eq!(brief(Phase::GettingReady, None, None).as_deref(), Some("Preparing…"));
        assert_eq!(
            brief(Phase::Off, Some(NOW - 2 * 3_600_000), None).as_deref(),
            Some("beta.41 · seen 2h ago")
        );
        assert_eq!(brief(Phase::Off, None, None).as_deref(), Some("Can’t be reached"));
        // (The whole line stays, for resting on it.)
        let done = line(Some(Phase::Done), Some("0.8.0-beta.42"), "0.8.0-beta.42", None, NOW, None);
        assert_eq!(done.words, "beta.42 · Up to date");
        assert_eq!(done.short, None, "`short` stays a warning's");
        // Only behind: what it runs, and no step.
        let behind = line(None, Some("0.8.0-beta.41"), "0.8.0-beta.42", None, NOW, None);
        assert_eq!((behind.words.as_str(), behind.phase), ("beta.41", None));
    }
}
