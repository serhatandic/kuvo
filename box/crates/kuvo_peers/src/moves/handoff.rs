//! A source's departure and a destination's activation survive either
//! resident stopping between journal, ownership, and receipt writes.

use std::{collections::BTreeSet, io, path::Path};

use kuvo_store::{files, locks::try_file_lock};
use serde_json::Value;

use super::{
    Activation, DEPARTED_FOR, DEPARTURE, Departure, Journal, Kind, Role, Stage, departures, journal_file,
    journals,
    receipt::{Decided, Decision, Receipts},
};
use crate::reach::Millis;

pub(super) fn begin_activation(
    run: &Path,
    record: &mut Journal,
    at: Millis,
    last: Option<String>,
) -> io::Result<bool> {
    if record.role != Role::To
        || record.dropping
        || !record.complete
        || record.set_up_since.is_some()
        || record.sessions.is_empty() && record.kind != Some(Kind::Group)
    {
        return Ok(false);
    }
    if record.activation.is_none() {
        record.activation = Some(Activation { at, last });
        record.save(run)?;
    }
    Ok(true)
}

/// Claim the routed ownership without lifting the prompt fence. Queue
/// restoration still runs under the activation journal after this write.
pub(super) fn claim_destination(run: &Path, record: &Journal, here: &str) -> io::Result<()> {
    let activation = record.activation.as_ref().ok_or_else(no_activation)?;
    if record.to.as_deref() != Some(here)
        || journals(run)
            .map_err(io::Error::other)?
            .iter()
            .any(|other| {
                other.id != record.id
                    && other.live()
                    && other.step.as_deref() != Some("check")
                    && (record.covers(&other.thing)
                        || other.sessions.iter().any(|session| record.covers(session)))
            })
    {
        return Err(io::Error::other("Waiting for the accepted move ownership."));
    }
    note_owners(run, record, here, activation.at, true)
}

/// Called after held records and queues are safe to run. A lost wire reply
/// can be recovered from the immutable receipt without reopening the bundle.
pub(super) fn commit_destination(run: &Path, record: &Journal) -> io::Result<()> {
    let activation = record.activation.as_ref().ok_or_else(no_activation)?;
    let payloads = if record.verify_payloads {
        Some(
            record
                .payloads
                .clone()
                .ok_or_else(|| io::Error::other("The move’s file inventory is unavailable."))?,
        )
    } else {
        None
    };
    Receipts::open(run)
        .record(
            &record.id,
            &Decision {
                decided: Decided::Switched,
                at: activation.at,
                last: activation.last.clone(),
                peer: Some(record.peer.clone()),
                bundle: record.bundle.clone(),
                payloads,
            },
            &record.sessions,
        )
        .map_err(io::Error::other)
}

pub(super) fn retire_source(run: &Path, record: &mut Journal, at: Millis) -> io::Result<()> {
    if record.role != Role::From || !record.stage.switched() {
        return Err(io::Error::other("Ownership has not been switched"));
    }
    if record.stage != Stage::Finishing {
        record.stage = Stage::Finishing;
        record.step = Some("done".into());
        record.save(run)?;
    }
    note_owners(run, record, &record.peer, at, false)
}

pub(super) fn remove_completed(run: &Path, record: &Journal) -> io::Result<()> {
    // Remove the staged bytes first. A restart can proceed from the receipt
    // even if durable retirement of the move journal itself was interrupted.
    files::remove_tree_synced(&run.join("moves").join(&record.id))?;
    if record.extra.contains_key("trip") {
        files::remove_file_synced(&run.join("moves").join(format!("{}.cancel", record.id)))?;
    }
    files::remove_file_synced(&journal_file(run, &record.id))
}

fn note_owners(
    run: &Path,
    record: &Journal,
    key: &str,
    at: Millis,
    arrived: bool,
) -> io::Result<()> {
    write_owners(
        run,
        std::iter::once(&record.thing)
            .filter(|_| matches!(record.kind, Some(Kind::Chat | Kind::Group)))
            .chain(record.sessions.iter())
            .map(String::as_str),
        key,
        at,
        arrived,
    )
}

fn write_owners<'a>(
    run: &Path,
    ids: impl IntoIterator<Item = &'a str>,
    key: &str,
    at: Millis,
    arrived: bool,
) -> io::Result<()> {
    let root = run.join("moves");
    files::create_private_dirs(&root)?;
    // (One task moves conversations, so nobody's waited for.)
    let _lock = try_file_lock(&root.join(".departures-edit.lock"))?;
    let arrived = arrived.then_some(true);
    let mut rows = departures(run).map_err(io::Error::other)?;
    let mut changed = BTreeSet::new();
    let mut add = Vec::new();
    for id in ids {
        if !rows.iter().any(|row| {
            row.session == id
                && row.key == key
                && row.arrived == arrived
                && row.queue.is_none()
        }) && changed.insert(id)
        {
            add.push(Departure {
                session: id.into(),
                key: key.into(),
                at,
                arrived,
                queue: None,
            });
        }
    }
    if add.is_empty() {
        return Ok(());
    }
    rows.retain(|row| !changed.contains(row.session.as_str()) && at.saturating_sub(row.at) < DEPARTED_FOR);
    rows.extend(add);
    let encoded = rows
        .into_iter()
        .map(|row| {
            let Value::Object(fields) = serde_json::to_value(row)? else {
                unreachable!("a departure serializes to an object");
            };
            Ok(DEPARTURE.encode(fields))
        })
        .collect::<Result<Vec<_>, serde_json::Error>>()?;
    files::write_atomic_through(
        &root.join("moved.json"),
        &serde_json::to_vec(&encoded)?,
        run,
    )
}

fn no_activation() -> io::Error {
    io::Error::other("The move has no durable activation")
}

impl Journal {
    pub(super) fn covers(&self, id: &str) -> bool {
        self.thing == id || self.sessions.iter().any(|session| session == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_conversations_went_is_forgotten_a_month_later_and_their_decisions_a_year_later() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let day: Millis = 24 * 3_600_000;
        let went = |id: &str, at| write_owners(&run, [id], "other", at * day, false).unwrap();
        let known = || departures(&run).unwrap().into_iter().map(|row| row.session).collect::<Vec<_>>();
        went("ses_a", 100);
        went("ses_b", 129);
        assert_eq!(known(), ["ses_a", "ses_b"]);
        went("ses_c", 131);
        assert_eq!(known(), ["ses_b", "ses_c"]);

        let decided = |id: &str| Receipts::open(&run).record(id, &Decision {
            decided: Decided::Switched, at: 1, last: None, peer: None, bundle: Default::default(), payloads: None,
        }, &["ses_a".into()]).unwrap();
        let of = |folder: &str, id: &str| run.join("moves").join(folder).join(format!("{id}.json"));
        for (id, days) in [("mov_old", 366), ("mov_later", 364)] {
            decided(id);
            for folder in ["decisions", "decision-hints"] {
                let at = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 24 * 3600);
                std::fs::File::options().write(true).open(of(folder, id)).unwrap().set_modified(at).unwrap();
            }
        }
        decided("mov_new");
        for folder in ["decisions", "decision-hints"] {
            assert_eq!(["mov_old", "mov_later", "mov_new"].map(|id| of(folder, id).exists()), [false, true, true]);
        }
    }
}
